//! Host-owned local/project Hooks bridge (`~/.grow/hooks/` + trusted `<git_root>/.grow/hooks/`).
//!
//! Wraps `hooks::HookRegistry` and `hooks::dispatcher` with folder-trust enforcement and
//! provides TUI `/hooks` modal inspection and toggle mutations without plugin dependencies.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use hooks::config::{HandlerType, HookSpec};
use hooks::discovery::{HookRegistry, HookSource, load_hooks_from_sources};
use hooks::dispatcher::{
    PreToolUseResult, StopDispatchResult, dispatch_non_blocking, dispatch_pre_tool_use,
    dispatch_stop, dispatch_user_prompt_submit,
};
use hooks::event::{HookEventEnvelope, HookEventName, HookPayload};
use hooks::result::HookDecision;
use hooks::runner::RunContext;
use parking_lot::RwLock;

use crate::live_config::{EffectiveProvenance, SessionOverlay, TriStateOverride};
use crate::trust::{is_folder_trusted, workspace_key};
use crate::types::{
    ActionOutcome, HookEvent, HookHandlerType, HookInfo, HooksAction, HooksListResponse,
    OutcomeStatus,
};

pub struct RuntimeHooks {
    cwd: PathBuf,
    workspace_root: PathBuf,
    grow_home: Option<PathBuf>,
    user_hooks_dir: Option<PathBuf>,
    extra_sources: RwLock<Vec<PathBuf>>,
    global_enabled: RwLock<bool>,
    project_enabled: RwLock<bool>,
    session_overrides: RwLock<BTreeMap<String, TriStateOverride>>,
    registry: RwLock<HookRegistry>,
}

impl RuntimeHooks {
    pub fn load_for_cwd(cwd: &Path) -> Self {
        let grow_home = config::user_grow_home();
        let user_hooks_dir = grow_home.as_ref().map(|h| h.join("hooks"));
        Self::load_with_home(cwd, grow_home, user_hooks_dir, is_folder_trusted(cwd))
    }

    pub fn load_for_cwd_in(cwd: &Path, grow_home: &Path) -> Self {
        Self::load_with_home(
            cwd,
            Some(grow_home.to_path_buf()),
            Some(grow_home.join("hooks")),
            is_folder_trusted(cwd),
        )
    }

    pub fn load_with_dirs(
        cwd: &Path,
        user_hooks_dir: Option<PathBuf>,
        project_trusted: bool,
    ) -> Self {
        let grow_home = user_hooks_dir
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        Self::load_with_home(cwd, grow_home, user_hooks_dir, project_trusted)
    }

    fn load_with_home(
        cwd: &Path,
        grow_home: Option<PathBuf>,
        user_hooks_dir: Option<PathBuf>,
        project_trusted: bool,
    ) -> Self {
        let workspace_root = workspace_key(cwd);
        let extra_sources = grow_home
            .as_deref()
            .map(|h| read_extra_hook_sources(&h.join("config.toml")))
            .unwrap_or_default();
        let registry = discover_registry(
            &workspace_root,
            user_hooks_dir.as_deref(),
            &extra_sources,
            true,
            project_trusted,
        );
        Self {
            cwd: cwd.to_path_buf(),
            workspace_root,
            grow_home,
            user_hooks_dir,
            extra_sources: RwLock::new(extra_sources),
            global_enabled: RwLock::new(true),
            project_enabled: RwLock::new(project_trusted),
            session_overrides: RwLock::new(BTreeMap::new()),
            registry: RwLock::new(registry),
        }
    }

    fn config_path(&self) -> Option<PathBuf> {
        self.grow_home.as_ref().map(|h| h.join("config.toml"))
    }

    fn enable_hook_persisted(&self, hook_name: &str) -> Result<bool, String> {
        match self.config_path() {
            Some(path) => hooks::trust::enable_hook_in_config(hook_name, &path),
            None => hooks::trust::enable_hook(hook_name),
        }
    }

    fn disable_hook_persisted(&self, hook_name: &str) -> Result<(), String> {
        match self.config_path() {
            Some(path) => hooks::trust::disable_hook_in_config(hook_name, &path),
            None => hooks::trust::disable_hook(hook_name),
        }
    }

    pub fn reload(&self) {
        let global_on = *self.global_enabled.read();
        let project_on = *self.project_enabled.read() && is_folder_trusted(&self.cwd);
        let extras = self.extra_sources.read().clone();
        let mut next = discover_registry(
            &self.workspace_root,
            self.user_hooks_dir.as_deref(),
            &extras,
            global_on,
            project_on,
        );
        let map = hooks_override_bool_map(&self.session_overrides.read());
        next.set_session_overrides(map);
        *self.registry.write() = next;
    }

    /// Apply ephemeral session-level hook overrides from a [`SessionOverlay`] without touching disk.
    pub fn apply_session_overlay(&self, overlay: &SessionOverlay) {
        *self.session_overrides.write() = overlay.hooks.clone();
        self.registry
            .write()
            .set_session_overrides(overlay.hooks_override_map());
    }

    pub fn list_hooks(&self) -> HooksListResponse {
        let reg = self.registry.read();
        let overrides = self.session_overrides.read();
        let cfg_path = self.config_path();
        let hooks = reg
            .all_hooks()
            .into_iter()
            .map(|spec| spec_to_hook_info(spec, &overrides, cfg_path.as_deref()))
            .collect();
        HooksListResponse {
            hooks,
            project_trusted: is_folder_trusted(&self.cwd),
            load_errors: Vec::new(),
        }
    }

    pub fn apply_action(&self, action: HooksAction) -> ActionOutcome {
        match action {
            HooksAction::Enable { hook_name } => match self.enable_hook_persisted(&hook_name) {
                Ok(_) => {
                    self.reload();
                    ActionOutcome {
                        status: OutcomeStatus::Success,
                        message: format!("Enabled hook '{hook_name}'"),
                        requires_reload: false,
                        requires_restart: false,
                    }
                }
                Err(err) => ActionOutcome {
                    status: OutcomeStatus::InternalError,
                    message: err,
                    requires_reload: false,
                    requires_restart: false,
                },
            },
            HooksAction::Disable { hook_name } => match self.disable_hook_persisted(&hook_name) {
                Ok(()) => {
                    self.reload();
                    ActionOutcome {
                        status: OutcomeStatus::Success,
                        message: format!("Disabled hook '{hook_name}'"),
                        requires_reload: false,
                        requires_restart: false,
                    }
                }
                Err(err) => ActionOutcome {
                    status: OutcomeStatus::InternalError,
                    message: err,
                    requires_reload: false,
                    requires_restart: false,
                },
            },
            HooksAction::TrustProject => {
                crate::trust::grant_folder_trust(&self.cwd);
                *self.project_enabled.write() = true;
                self.reload();
                ActionOutcome {
                    status: OutcomeStatus::Success,
                    message: format!("Trusted project hooks for {}", self.cwd.display()),
                    requires_reload: false,
                    requires_restart: false,
                }
            }
            HooksAction::Add { path } => {
                let candidate = PathBuf::from(path.trim());
                if candidate.as_os_str().is_empty() || !candidate.exists() {
                    return ActionOutcome {
                        status: OutcomeStatus::ValidationError,
                        message: format!("Hooks path does not exist: '{path}'"),
                        requires_reload: false,
                        requires_restart: false,
                    };
                }
                let canonical = std::fs::canonicalize(&candidate).unwrap_or(candidate);
                {
                    let mut extras = self.extra_sources.write();
                    if !extras.iter().any(|p| p == &canonical) {
                        extras.push(canonical.clone());
                    }
                    if let Some(cfg_path) = self.config_path()
                        && let Err(err) = write_extra_hook_sources(&cfg_path, &extras)
                    {
                        return ActionOutcome {
                            status: OutcomeStatus::InternalError,
                            message: err,
                            requires_reload: false,
                            requires_restart: false,
                        };
                    }
                }
                self.reload();
                ActionOutcome {
                    status: OutcomeStatus::Success,
                    message: format!("Added hooks source '{}'", canonical.display()),
                    requires_reload: false,
                    requires_restart: false,
                }
            }
            HooksAction::Remove { path } => {
                let trimmed = path.trim();
                let canonical_target = std::fs::canonicalize(trimmed).ok();
                {
                    let mut extras = self.extra_sources.write();
                    extras.retain(|p| {
                        let s = p.to_string_lossy();
                        if s == trimmed || s.starts_with(trimmed) {
                            return false;
                        }
                        if let Some(ref c) = canonical_target
                            && (p == c || p.starts_with(c))
                        {
                            return false;
                        }
                        true
                    });
                    if let Some(cfg_path) = self.config_path()
                        && let Err(err) = write_extra_hook_sources(&cfg_path, &extras)
                    {
                        return ActionOutcome {
                            status: OutcomeStatus::InternalError,
                            message: err,
                            requires_reload: false,
                            requires_restart: false,
                        };
                    }
                }
                self.reload();
                self.registry.write().remove_by_prefix(trimmed);
                ActionOutcome {
                    status: OutcomeStatus::Success,
                    message: format!("Removed hooks from '{path}'"),
                    requires_reload: false,
                    requires_restart: false,
                }
            }
            HooksAction::Reload => {
                self.reload();
                ActionOutcome {
                    status: OutcomeStatus::Success,
                    message: "Reloaded hooks".to_owned(),
                    requires_reload: false,
                    requires_restart: false,
                }
            }
            HooksAction::ToggleSource {
                hook_names,
                disable,
            } => {
                for name in &hook_names {
                    if disable {
                        let _ = self.disable_hook_persisted(name);
                    } else {
                        let _ = self.enable_hook_persisted(name);
                    }
                }
                self.reload();
                ActionOutcome {
                    status: OutcomeStatus::Success,
                    message: format!(
                        "{} {} hook(s)",
                        if disable { "Disabled" } else { "Enabled" },
                        hook_names.len()
                    ),
                    requires_reload: false,
                    requires_restart: false,
                }
            }
        }
    }

    pub async fn check_user_prompt(&self, session_id: &str, prompt: &str) -> HookDecision {
        let reg = self.registry.read().clone();
        if !reg.has_enabled_hooks(HookEventName::UserPromptSubmit) {
            return HookDecision::Allow;
        }
        let ws = self.workspace_root.to_string_lossy().into_owned();
        let envelope = HookEventEnvelope {
            hook_event_name: HookEventName::UserPromptSubmit,
            session_id: session_id.to_owned(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            workspace_root: ws.clone(),
            timestamp: Utc::now().to_rfc3339(),
            transcript_path: None,
            client_identifier: Some("grow-v3".to_owned()),
            prompt_id: None,
            permission_mode: None,
            payload: HookPayload::UserPromptSubmit {
                prompt: Some(prompt.to_owned()),
            },
        };
        let ctx = RunContext {
            session_id,
            workspace_root: &ws,
            process_scope: None,
        };
        dispatch_user_prompt_submit(&reg, &envelope, &ctx)
            .await
            .decision
    }

    pub async fn check_pre_tool_use(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_use_id: &str,
        tool_input: &serde_json::Value,
        permission_mode: &str,
    ) -> PreToolUseResult {
        self.check_pre_tool_use_in(
            session_id,
            tool_name,
            tool_use_id,
            tool_input,
            permission_mode,
            None,
        )
        .await
    }

    pub async fn check_pre_tool_use_in(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_use_id: &str,
        tool_input: &serde_json::Value,
        permission_mode: &str,
        cwd_override: Option<&Path>,
    ) -> PreToolUseResult {
        let reg = self.registry.read().clone();
        if !reg.has_enabled_hooks(HookEventName::PreToolUse) {
            return PreToolUseResult {
                decision: HookDecision::Allow,
                results: Vec::new(),
            };
        }
        let ws = self.workspace_root.to_string_lossy().into_owned();
        let eff_cwd = cwd_override.unwrap_or(&self.cwd);
        let envelope = HookEventEnvelope {
            hook_event_name: HookEventName::PreToolUse,
            session_id: session_id.to_owned(),
            cwd: eff_cwd.to_string_lossy().into_owned(),
            workspace_root: ws.clone(),
            timestamp: Utc::now().to_rfc3339(),
            transcript_path: None,
            client_identifier: Some("grow-v3".to_owned()),
            prompt_id: None,
            permission_mode: Some(permission_mode.to_owned()),
            payload: HookPayload::PreToolUse {
                tool_name: tool_name.to_owned(),
                tool_use_id: tool_use_id.to_owned(),
                tool_input: tool_input.clone(),
                tool_input_truncated: false,
                subagent_type: None,
            },
        };
        let ctx = RunContext {
            session_id,
            workspace_root: &ws,
            process_scope: None,
        };
        dispatch_pre_tool_use(&reg, &envelope, &ctx).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn notify_post_tool_use(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_use_id: &str,
        tool_input: &serde_json::Value,
        tool_result: &serde_json::Value,
        duration_ms: u64,
        cwd_override: Option<&Path>,
    ) {
        let reg = self.registry.read().clone();
        if !reg.has_enabled_hooks(HookEventName::PostToolUse) {
            return;
        }
        let ws = self.workspace_root.to_string_lossy().into_owned();
        let eff_cwd = cwd_override.unwrap_or(&self.cwd);
        let envelope = HookEventEnvelope {
            hook_event_name: HookEventName::PostToolUse,
            session_id: session_id.to_owned(),
            cwd: eff_cwd.to_string_lossy().into_owned(),
            workspace_root: ws.clone(),
            timestamp: Utc::now().to_rfc3339(),
            transcript_path: None,
            client_identifier: Some("grow-v3".to_owned()),
            prompt_id: None,
            permission_mode: None,
            payload: HookPayload::PostToolUse {
                tool_name: tool_name.to_owned(),
                tool_use_id: tool_use_id.to_owned(),
                tool_input: tool_input.clone(),
                tool_result: tool_result.clone(),
                tool_input_truncated: false,
                tool_result_truncated: false,
                duration_ms: Some(duration_ms),
                is_backgrounded: false,
                subagent_type: None,
            },
        };
        let ctx = RunContext {
            session_id,
            workspace_root: &ws,
            process_scope: None,
        };
        let _ = dispatch_non_blocking(&reg, HookEventName::PostToolUse, &envelope, &ctx).await;
    }

    pub async fn notify_session_start(&self, session_id: &str, source: &str, model_id: Option<&str>) {
        let reg = self.registry.read().clone();
        if !reg.has_enabled_hooks(HookEventName::SessionStart) {
            return;
        }
        let ws = self.workspace_root.to_string_lossy().into_owned();
        let envelope = HookEventEnvelope {
            hook_event_name: HookEventName::SessionStart,
            session_id: session_id.to_owned(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            workspace_root: ws.clone(),
            timestamp: Utc::now().to_rfc3339(),
            transcript_path: None,
            client_identifier: Some("grow-v3".to_owned()),
            prompt_id: None,
            permission_mode: None,
            payload: HookPayload::SessionStart {
                source: source.to_owned(),
                model_id: model_id.map(str::to_owned),
                agent_type: None,
            },
        };
        let ctx = RunContext {
            session_id,
            workspace_root: &ws,
            process_scope: None,
        };
        let _ = dispatch_non_blocking(&reg, HookEventName::SessionStart, &envelope, &ctx).await;
    }

    pub async fn notify_session_end(&self, session_id: &str, reason: &str) {
        let reg = self.registry.read().clone();
        if !reg.has_enabled_hooks(HookEventName::SessionEnd) {
            return;
        }
        let ws = self.workspace_root.to_string_lossy().into_owned();
        let envelope = HookEventEnvelope {
            hook_event_name: HookEventName::SessionEnd,
            session_id: session_id.to_owned(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            workspace_root: ws.clone(),
            timestamp: Utc::now().to_rfc3339(),
            transcript_path: None,
            client_identifier: Some("grow-v3".to_owned()),
            prompt_id: None,
            permission_mode: None,
            payload: HookPayload::SessionEnd {
                reason: reason.to_owned(),
                turn_count: None,
                tool_call_count: None,
            },
        };
        let ctx = RunContext {
            session_id,
            workspace_root: &ws,
            process_scope: None,
        };
        let _ = dispatch_non_blocking(&reg, HookEventName::SessionEnd, &envelope, &ctx).await;
    }

    pub async fn check_stop(
        &self,
        session_id: &str,
        last_assistant_message: Option<String>,
        stop_hook_active: bool,
        cwd_override: Option<&Path>,
    ) -> StopDispatchResult {
        let reg = self.registry.read().clone();
        if !reg.has_enabled_hooks(HookEventName::Stop) {
            return StopDispatchResult::default();
        }
        let ws = self.workspace_root.to_string_lossy().into_owned();
        let eff_cwd = cwd_override.unwrap_or(&self.cwd);
        let envelope = HookEventEnvelope {
            hook_event_name: HookEventName::Stop,
            session_id: session_id.to_owned(),
            cwd: eff_cwd.to_string_lossy().into_owned(),
            workspace_root: ws.clone(),
            timestamp: Utc::now().to_rfc3339(),
            transcript_path: None,
            client_identifier: Some("grow-v3".to_owned()),
            prompt_id: None,
            permission_mode: None,
            payload: HookPayload::Stop {
                reason: "end_turn".to_owned(),
                stop_hook_active,
                last_assistant_message,
                background_tasks: Some(Vec::new()),
                session_crons: Some(Vec::new()),
            },
        };
        let ctx = RunContext {
            session_id,
            workspace_root: &ws,
            process_scope: None,
        };
        dispatch_stop(&reg, HookEventName::Stop, &envelope, &ctx).await
    }

    pub async fn check_subagent_stop(
        &self,
        session_id: &str,
        subagent_id: &str,
        subagent_type: &str,
        last_assistant_message: Option<String>,
        stop_hook_active: bool,
        cwd_override: Option<&Path>,
    ) -> StopDispatchResult {
        let reg = self.registry.read().clone();
        if !reg.has_enabled_hooks(HookEventName::SubagentStop) {
            return StopDispatchResult::default();
        }
        let ws = self.workspace_root.to_string_lossy().into_owned();
        let eff_cwd = cwd_override.unwrap_or(&self.cwd);
        let envelope = HookEventEnvelope {
            hook_event_name: HookEventName::SubagentStop,
            session_id: session_id.to_owned(),
            cwd: eff_cwd.to_string_lossy().into_owned(),
            workspace_root: ws.clone(),
            timestamp: Utc::now().to_rfc3339(),
            transcript_path: None,
            client_identifier: Some("grow-v3".to_owned()),
            prompt_id: None,
            permission_mode: None,
            payload: HookPayload::SubagentStop {
                phase: hooks::event::SubagentStopPhase::Gate,
                subagent_id: subagent_id.to_owned(),
                subagent_type: subagent_type.to_owned(),
                stop_hook_active: Some(stop_hook_active),
                last_assistant_message,
            },
        };
        let ctx = RunContext {
            session_id,
            workspace_root: &ws,
            process_scope: None,
        };
        dispatch_stop(&reg, HookEventName::SubagentStop, &envelope, &ctx).await
    }
}

fn discover_registry(
    workspace_root: &Path,
    user_dir: Option<&Path>,
    extra_sources: &[PathBuf],
    global_enabled: bool,
    project_enabled: bool,
) -> HookRegistry {
    let project_dir = workspace_root.join(".grow").join("hooks");

    let mut global_sources = Vec::new();
    if global_enabled {
        if let Some(dir) = user_dir
            && dir.is_dir()
        {
            global_sources.push(HookSource::Directory(dir));
        }
        for extra in extra_sources {
            if extra.is_dir() {
                global_sources.push(HookSource::Directory(extra.as_path()));
            } else if extra.is_file() {
                global_sources.push(HookSource::HookFile(extra.as_path()));
            }
        }
    }

    let mut project_sources = Vec::new();
    if project_enabled && project_dir.is_dir() {
        project_sources.push(HookSource::Directory(&project_dir));
    }

    let (registry, errors) = load_hooks_from_sources(&global_sources, &project_sources);
    for err in errors {
        tracing::warn!(%err, "hooks_bridge: hook configuration warning");
    }
    registry
}

fn read_extra_hook_sources(config_path: &Path) -> Vec<PathBuf> {
    let Ok(content) = std::fs::read_to_string(config_path) else {
        return Vec::new();
    };
    let Ok(root) = toml::from_str::<toml::Value>(&content) else {
        return Vec::new();
    };
    root.get("hooks")
        .and_then(|h| h.get("extra_sources"))
        .and_then(toml::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(toml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

fn write_extra_hook_sources(config_path: &Path, sources: &[PathBuf]) -> Result<(), String> {
    let items: Vec<String> = sources
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    config::fs_atomic::mutate_toml_file_atomically(config_path, move |doc| {
        let hooks_item = doc.entry("hooks").or_insert_with(toml_edit::table);
        let hooks_table = hooks_item
            .as_table_mut()
            .ok_or_else(|| "`hooks` in config.toml is not a table".to_owned())?;
        let mut arr = toml_edit::Array::new();
        for entry in &items {
            arr.push(entry.as_str());
        }
        hooks_table.insert("extra_sources", toml_edit::value(arr));
        Ok((true, ()))
    })
    .map_err(|e| format!("failed to update [hooks].extra_sources in config.toml: {e}"))
}

fn hooks_override_bool_map(
    overrides: &BTreeMap<String, TriStateOverride>,
) -> std::collections::HashMap<String, bool> {
    overrides
        .iter()
        .filter_map(|(k, v)| match v {
            TriStateOverride::Enabled => Some((k.clone(), true)),
            TriStateOverride::Disabled => Some((k.clone(), false)),
            TriStateOverride::Inherit => None,
        })
        .collect()
}

fn spec_to_hook_info(
    spec: &HookSpec,
    session_overrides: &BTreeMap<String, TriStateOverride>,
    config_path: Option<&Path>,
) -> HookInfo {
    let event = match spec.event {
        HookEventName::SessionStart => HookEvent::SessionStart,
        HookEventName::UserPromptSubmit => HookEvent::UserPromptSubmit,
        HookEventName::PreToolUse => HookEvent::PreToolUse,
        HookEventName::PostToolUse => HookEvent::PostToolUse,
        HookEventName::PostToolUseFailure => HookEvent::PostToolUseFailure,
        HookEventName::PermissionDenied => HookEvent::PermissionDenied,
        HookEventName::Stop => HookEvent::Stop,
        HookEventName::StopFailure => HookEvent::StopFailure,
        HookEventName::StopCancelled => HookEvent::StopCancelled,
        HookEventName::Notification => HookEvent::Notification,
        HookEventName::SubagentStart => HookEvent::SubagentStart,
        HookEventName::SubagentStop => HookEvent::SubagentStop,
        HookEventName::PreCompact => HookEvent::PreCompact,
        HookEventName::PostCompact => HookEvent::PostCompact,
        HookEventName::SessionEnd => HookEvent::SessionEnd,
    };
    let handler_type = match spec.handler_type {
        HandlerType::Command => HookHandlerType::Command,
        HandlerType::Http => HookHandlerType::Http,
    };
    let disabled_on_disk = match config_path {
        Some(path) => hooks::trust::is_hook_disabled_in_config(&spec.name, path),
        None => hooks::trust::is_hook_disabled(&spec.name),
    };
    let disk_disabled = !spec.enabled || disabled_on_disk;
    let (disabled, provenance) = match session_overrides.get(&spec.name).copied() {
        Some(TriStateOverride::Enabled) => (false, EffectiveProvenance::SessionOverride),
        Some(TriStateOverride::Disabled) => (true, EffectiveProvenance::SessionOverride),
        Some(TriStateOverride::Inherit) | None => (disk_disabled, EffectiveProvenance::Disk),
    };
    HookInfo {
        name: spec.name.clone(),
        event,
        handler_type,
        matcher: spec.configured_matcher.clone(),
        command: spec.command_raw.clone(),
        url: spec.url_raw.clone(),
        timeout_ms: spec.timeout_ms,
        source_dir: spec.source_dir.display().to_string(),
        disabled,
        disk_disabled,
        provenance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn empty_hooks_directory_allows_pre_tool_use_and_lists_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let hooks = RuntimeHooks::load_with_dirs(dir.path(), None, false);
        assert!(hooks.list_hooks().hooks.is_empty());
        let res = hooks
            .check_pre_tool_use("s1", "bash", "call_1", &serde_json::json!({"command": "ls"}), "ask")
            .await;
        assert!(matches!(res.decision, HookDecision::Allow));
    }

    #[test]
    fn hooks_add_remove_and_disable_scope_to_grow_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow_home");
        let ws = dir.path().join("ws");
        let extra_dir = dir.path().join("custom_hooks");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&extra_dir).unwrap();
        std::fs::write(
            extra_dir.join("audit.json"),
            r#"{"hooks":{"pre_tool_use":[{"matcher":"bash","hooks":[{"type":"command","command":"true"}]}]}}"#,
        )
        .unwrap();

        let hooks = RuntimeHooks::load_for_cwd_in(&ws, &home);
        assert!(hooks.list_hooks().hooks.is_empty());

        // Add missing path fails cleanly with InvalidInput.
        let missing = hooks.apply_action(HooksAction::Add {
            path: dir.path().join("nope").display().to_string(),
        });
        assert_eq!(missing.status, OutcomeStatus::ValidationError);

        // Add valid custom hooks directory persists to grow_home/config.toml and loads hooks.
        let added = hooks.apply_action(HooksAction::Add {
            path: extra_dir.display().to_string(),
        });
        assert_eq!(added.status, OutcomeStatus::Success);
        let listed = hooks.list_hooks();
        assert_eq!(listed.hooks.len(), 1);
        let hook_name = listed.hooks[0].name.clone();

        // Reloading from disk picks up persisted extra_sources from grow_home/config.toml!
        let reloaded = RuntimeHooks::load_for_cwd_in(&ws, &home);
        assert_eq!(reloaded.list_hooks().hooks.len(), 1);

        // Disable/Enable writes to grow_home/config.toml rather than user home.
        assert_eq!(
            reloaded
                .apply_action(HooksAction::Disable {
                    hook_name: hook_name.clone()
                })
                .status,
            OutcomeStatus::Success
        );
        assert!(reloaded.list_hooks().hooks[0].disk_disabled);

        // Remove strips from grow_home/config.toml and reloads empty.
        assert_eq!(
            reloaded
                .apply_action(HooksAction::Remove {
                    path: extra_dir.display().to_string()
                })
                .status,
            OutcomeStatus::Success
        );
        assert!(reloaded.list_hooks().hooks.is_empty());
        assert!(
            RuntimeHooks::load_for_cwd_in(&ws, &home)
                .list_hooks()
                .hooks
                .is_empty()
        );
    }
}
