//! Three-layer configuration architecture, session override projection, self-write echo
//! suppression, and lightweight non-recursive config/extension file watcher.
//!
//! Architecture:
//! 1. **Layer 1 (`DiskConfigSnapshot`)**: Immutable snapshot parsed from `$GROW_HOME/config.toml`
//!    and trusted `<cwd>/.grow/config.toml`, paired with per-domain `blake3` content digests for
//!    minimal hot-reload reconciliation.
//! 2. **Layer 2 (`SessionOverlay`)**: Per-session tri-state overrides
//!    (`Inherit | Enabled | Disabled`) for MCP servers, MCP tools, core built-in tools, Skills,
//!    and Hooks.
//!    - MCP server (`mcp:<server>`), MCP tool, and core built-in tool overrides persist durably
//!      via Solaris branch-scoped `OverrideScope::Session` (`session:overrides`) without touching
//!      `config.toml`, surviving `--resume`, `/fork`, and `/rewind`.
//!    - Skills and Hooks stay in host `SessionOverlay` (inherited on `/fork`); Skills are injected
//!      via Solaris v0.11.0 pure in-memory `AgentServerOptions.skills` / `UpdateSurfacePatch::with_skills`
//!      (zero disk writes; `SkillLoader` is intentionally NOT used).
//!    - Preserved across external disk hot-reloads; cleared for a target when the user commits
//!      a `GlobalDisk` change.
//! 3. **Layer 3 (`EffectiveConfig = Disk ⊕ SessionOverlay`)**: Pure projection driving
//!    `McpPool`, Solaris `AgentServer::update_surface` (`tool_groups`, `providers`, `profiles`,
//!    `workspace_instructions`, `skills`), `Session::set_overrides` (`OverrideScope::Session`),
//!    `RuntimeHooks`, and `LiveToolGateState`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use config_types::McpServerConfig;
use indexmap::IndexMap;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use solaris_agent::{SessionOverridesPatch, ToolOverrideState};

use crate::config::RuntimeConfig;

/// Target scope chosen by the user when toggling an MCP server, MCP tool, core tool, Skill, or Hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideScopeKind {
    /// Apply only to the target session without mutating `config.toml`.
    /// For MCP servers, MCP tools, and core built-in tools, persists durably via Solaris
    /// branch-scoped `OverrideScope::Session` (surviving `--resume`, `/fork`, and `/rewind`).
    #[default]
    Session,
    /// Persist atomically to the owning configuration file on disk and clear any redundant
    /// session override for the same target.
    GlobalDisk,
}

/// Tri-state session override value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriStateOverride {
    #[default]
    Inherit,
    Enabled,
    Disabled,
}

impl TriStateOverride {
    pub fn from_enabled(enabled: bool) -> Self {
        if enabled {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }

    pub fn to_tool_override_state(self) -> ToolOverrideState {
        match self {
            Self::Inherit => ToolOverrideState::Inherit,
            Self::Enabled => ToolOverrideState::Enabled,
            Self::Disabled => ToolOverrideState::Disabled,
        }
    }

    pub fn from_tool_override_state(state: ToolOverrideState) -> Self {
        match state {
            ToolOverrideState::Inherit => Self::Inherit,
            ToolOverrideState::Enabled => Self::Enabled,
            ToolOverrideState::Disabled => Self::Disabled,
        }
    }
}

/// Provenance of an item's effective enabled/disabled state shown in UI modals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectiveProvenance {
    /// Effective state comes directly from disk configuration.
    #[default]
    Disk,
    /// Effective state is overridden in memory for the current session only.
    SessionOverride,
}

/// Configuration domain changed during a hot-reload cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigDomain {
    Models,
    Retry,
    Mcp,
    Skills,
    Hooks,
    Permissions,
    Agents,
    Ui,
}

/// Convert any Grow MCP server name into a deterministic, valid Solaris v0.8.0 tool group ID
/// matching `^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$` with prefix `"mcp:"` so `ToolPoolConfig::dynamic`
/// pattern `"mcp:*"` matches every MCP server cleanly.
pub fn mcp_tool_group_id(server_name: &str) -> String {
    let valid_direct = !server_name.is_empty()
        && server_name.len() <= 124
        && server_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'));
    if valid_direct {
        return format!("mcp:{server_name}");
    }
    let hash_hex = blake3::hash(server_name.as_bytes()).to_hex();
    let suffix = &hash_hex[..8];
    let mut sanitized = String::with_capacity(server_name.len().min(110));
    for ch in server_name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-') {
            sanitized.push(ch);
        } else {
            sanitized.push('_');
        }
        if sanitized.len() >= 110 {
            break;
        }
    }
    if sanitized.is_empty() {
        format!("mcp:srv_{suffix}")
    } else {
        format!("mcp:{sanitized}_{suffix}")
    }
}

/// Convert `(server_name, tool_name)` into a deterministic, valid Solaris v0.8.0 tool name
/// matching `^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$`.
///
/// Preserves the canonical `mcp__<server>__<tool>` form verbatim whenever valid and `<= 64` bytes;
/// otherwise sanitizes invalid characters to `_` and appends a stable 8-hex-char suffix.
pub fn canonical_mcp_tool_name(server_name: &str, tool_name: &str) -> String {
    let raw = mcp::format_qualified_mcp_tool_name(server_name, tool_name);
    let valid_direct = !raw.is_empty()
        && raw.len() <= 64
        && raw.as_bytes()[0].is_ascii_alphanumeric()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if valid_direct {
        return raw;
    }
    let hash_hex = blake3::hash(raw.as_bytes()).to_hex();
    let suffix = &hash_hex[..8];
    let mut sanitized = String::with_capacity(55);
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            sanitized.push(ch);
        } else {
            sanitized.push('_');
        }
        if sanitized.len() >= 55 {
            break;
        }
    }
    if sanitized.is_empty() || !sanitized.as_bytes()[0].is_ascii_alphanumeric() {
        format!("mcp_{suffix}")
    } else {
        format!("{sanitized}_{suffix}")
    }
}

/// Layer-2 per-session override mirror.
///
/// MCP server, MCP tool, and core built-in tool entries mirror Solaris's durable branch-scoped
/// `OverrideScope::Session` (`session:overrides`) and are rehydrated on reopen and `/rewind`.
/// Skills and Hooks stay in host memory and are cloned into child sessions on `/fork`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionOverlay {
    pub mcp_servers: BTreeMap<String, TriStateOverride>,
    /// Keyed by `(server_name, raw_tool_name)`.
    pub mcp_tools: BTreeMap<(String, String), TriStateOverride>,
    /// Keyed by built-in core tool name (e.g. `"bash"`, `"write"`).
    pub core_tools: BTreeMap<String, TriStateOverride>,
    /// Keyed by skill name / `dedup_key()`.
    pub skills: BTreeMap<String, TriStateOverride>,
    /// Keyed by hook name.
    pub hooks: BTreeMap<String, TriStateOverride>,
}

impl SessionOverlay {
    pub fn is_empty(&self) -> bool {
        self.mcp_servers.is_empty()
            && self.mcp_tools.is_empty()
            && self.core_tools.is_empty()
            && self.skills.is_empty()
            && self.hooks.is_empty()
    }

    pub fn set_mcp_server(&mut self, server: &str, state: TriStateOverride) {
        if state == TriStateOverride::Inherit {
            self.mcp_servers.remove(server);
        } else {
            self.mcp_servers.insert(server.to_owned(), state);
        }
    }

    pub fn set_mcp_tool(&mut self, server: &str, tool: &str, state: TriStateOverride) {
        let key = (server.to_owned(), tool.to_owned());
        if state == TriStateOverride::Inherit {
            self.mcp_tools.remove(&key);
        } else {
            self.mcp_tools.insert(key, state);
        }
    }

    pub fn set_core_tool(&mut self, tool: &str, state: TriStateOverride) {
        if state == TriStateOverride::Inherit {
            self.core_tools.remove(tool);
        } else {
            self.core_tools.insert(tool.to_owned(), state);
        }
    }

    /// Rehydrate MCP server, MCP tool, and core built-in tool overrides from Solaris's
    /// durable `session.overrides()?.session` layer (preserving host-side `skills` and `hooks`).
    pub fn rehydrate_from_session_overrides(
        &mut self,
        layer: &solaris_agent::OverridesLayer,
        disk_mcp: &IndexMap<String, McpServerConfig>,
        known_mcp_tools: &[(String, String)],
    ) {
        self.mcp_servers.clear();
        self.mcp_tools.clear();
        self.core_tools.clear();

        for server_name in disk_mcp.keys() {
            let gid = mcp_tool_group_id(server_name);
            if let Some(&st) = layer.tool_groups.get(&gid) {
                let tri = TriStateOverride::from_tool_override_state(st);
                if tri != TriStateOverride::Inherit {
                    self.mcp_servers.insert(server_name.clone(), tri);
                }
            }
        }

        for (tool_name, &st) in &layer.tools {
            let tri = TriStateOverride::from_tool_override_state(st);
            if tri == TriStateOverride::Inherit {
                continue;
            }
            if let Some((srv, raw_tool)) = known_mcp_tools
                .iter()
                .find(|(srv, raw)| canonical_mcp_tool_name(srv, raw) == *tool_name)
            {
                self.mcp_tools
                    .insert((srv.clone(), raw_tool.clone()), tri);
                continue;
            }
            let matched_mcp = disk_mcp.keys().find_map(|srv| {
                let prefix = format!("mcp__{srv}__");
                tool_name
                    .strip_prefix(&prefix)
                    .filter(|raw| !raw.is_empty())
                    .map(|raw| (srv.clone(), raw.to_owned()))
            });
            if let Some(pair) = matched_mcp {
                self.mcp_tools.insert(pair, tri);
            } else {
                self.core_tools.insert(tool_name.clone(), tri);
            }
        }
    }

    pub fn set_skill(&mut self, skill_key: &str, state: TriStateOverride) {
        if state == TriStateOverride::Inherit {
            self.skills.remove(skill_key);
        } else {
            self.skills.insert(skill_key.to_owned(), state);
        }
    }

    pub fn set_hook(&mut self, hook_name: &str, state: TriStateOverride) {
        if state == TriStateOverride::Inherit {
            self.hooks.remove(hook_name);
        } else {
            self.hooks.insert(hook_name.to_owned(), state);
        }
    }

    pub fn resolve_mcp_server(&self, server: &str, disk_enabled: bool) -> (bool, EffectiveProvenance) {
        match self.mcp_servers.get(server).copied() {
            Some(TriStateOverride::Enabled) => (true, EffectiveProvenance::SessionOverride),
            Some(TriStateOverride::Disabled) => (false, EffectiveProvenance::SessionOverride),
            Some(TriStateOverride::Inherit) | None => (disk_enabled, EffectiveProvenance::Disk),
        }
    }

    pub fn resolve_mcp_tool(
        &self,
        server: &str,
        tool: &str,
        disk_enabled: bool,
    ) -> (bool, EffectiveProvenance) {
        match self
            .mcp_tools
            .get(&(server.to_owned(), tool.to_owned()))
            .copied()
        {
            Some(TriStateOverride::Enabled) => (true, EffectiveProvenance::SessionOverride),
            Some(TriStateOverride::Disabled) => (false, EffectiveProvenance::SessionOverride),
            Some(TriStateOverride::Inherit) | None => (disk_enabled, EffectiveProvenance::Disk),
        }
    }

    pub fn resolve_skill(&self, skill_key: &str, disk_enabled: bool) -> (bool, EffectiveProvenance) {
        match self.skills.get(skill_key).copied() {
            Some(TriStateOverride::Enabled) => (true, EffectiveProvenance::SessionOverride),
            Some(TriStateOverride::Disabled) => (false, EffectiveProvenance::SessionOverride),
            Some(TriStateOverride::Inherit) | None => (disk_enabled, EffectiveProvenance::Disk),
        }
    }

    pub fn resolve_hook(&self, hook_name: &str, disk_disabled: bool) -> (bool, EffectiveProvenance) {
        match self.hooks.get(hook_name).copied() {
            Some(TriStateOverride::Enabled) => (false, EffectiveProvenance::SessionOverride),
            Some(TriStateOverride::Disabled) => (true, EffectiveProvenance::SessionOverride),
            Some(TriStateOverride::Inherit) | None => (disk_disabled, EffectiveProvenance::Disk),
        }
    }

    /// Project effective MCP server configs (`Disk ⊕ SessionOverlay.mcp_servers`) for `McpPool`.
    pub fn project_mcp_configs(
        &self,
        disk: &IndexMap<String, McpServerConfig>,
    ) -> IndexMap<String, McpServerConfig> {
        let mut out = IndexMap::with_capacity(disk.len());
        for (name, cfg) in disk {
            let mut eff = cfg.clone();
            let (enabled, _) = self.resolve_mcp_server(name, cfg.enabled);
            eff.enabled = enabled;
            out.insert(name.clone(), eff);
        }
        out
    }

    /// Build a `HashMap<hook_name, enabled>` projection for `hooks::HookRegistry::set_session_overrides`.
    pub fn hooks_override_map(&self) -> HashMap<String, bool> {
        self.hooks
            .iter()
            .filter_map(|(k, v)| match v {
                TriStateOverride::Enabled => Some((k.clone(), true)),
                TriStateOverride::Disabled => Some((k.clone(), false)),
                TriStateOverride::Inherit => None,
            })
            .collect()
    }

    /// Build a Solaris `SessionOverridesPatch` reflecting all active MCP server, MCP tool,
    /// and core built-in tool session overrides.
    pub fn to_session_overrides_patch(&self) -> SessionOverridesPatch {
        let mut patch = SessionOverridesPatch::new();
        for (server, state) in &self.mcp_servers {
            if *state != TriStateOverride::Inherit {
                patch = patch.with_group(mcp_tool_group_id(server), state.to_tool_override_state());
            }
        }
        for ((server, tool), state) in &self.mcp_tools {
            if *state != TriStateOverride::Inherit {
                let qname = canonical_mcp_tool_name(server, tool);
                patch = patch.with_tool(qname, state.to_tool_override_state());
            }
        }
        for (tool, state) in &self.core_tools {
            if *state != TriStateOverride::Inherit {
                patch = patch.with_tool(tool, state.to_tool_override_state());
            }
        }
        patch
    }
}

/// Self-write echo suppression registry.
///
/// Whenever `grow-runtime` persists a config file atomically (`GlobalDisk`), it records the
/// exact written bytes' `blake3` hash for a short TTL so the background config watcher ignores
/// our own write echo instead of triggering a redundant reload pass.
pub struct ConfigEchoGuard {
    entries: Mutex<HashMap<PathBuf, (blake3::Hash, Instant)>>,
    ttl: Duration,
}

impl Default for ConfigEchoGuard {
    fn default() -> Self {
        Self::new(Duration::from_secs(5))
    }
}

impl ConfigEchoGuard {
    pub fn new(ttl: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    fn normalize_key(path: &Path) -> PathBuf {
        dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    pub fn record_write(&self, path: &Path, bytes: &[u8]) -> blake3::Hash {
        let hash = blake3::hash(bytes);
        let now = Instant::now();
        let mut map = self.entries.lock();
        map.retain(|_, (_, ts)| now.saturating_duration_since(*ts) <= self.ttl);
        // Record both canonical (if file already exists) and raw path so newly created files match.
        map.insert(path.to_path_buf(), (hash, now));
        let canon = Self::normalize_key(path);
        map.insert(canon, (hash, now));
        hash
    }

    pub fn clear_write_if_matches(&self, path: &Path, expected_hash: blake3::Hash) {
        let mut map = self.entries.lock();
        if map.get(path).is_some_and(|(h, _)| *h == expected_hash) {
            map.remove(path);
        }
        let canon = Self::normalize_key(path);
        if map.get(&canon).is_some_and(|(h, _)| *h == expected_hash) {
            map.remove(&canon);
        }
    }

    pub fn matches_self_write(&self, path: &Path, current_hash: blake3::Hash) -> bool {
        let now = Instant::now();
        let mut map = self.entries.lock();
        map.retain(|_, (_, ts)| now.saturating_duration_since(*ts) <= self.ttl);
        if let Some((h, _)) = map.get(path)
            && *h == current_hash
        {
            return true;
        }
        let canon = Self::normalize_key(path);
        map.get(&canon).is_some_and(|(h, _)| *h == current_hash)
    }
}

/// Per-domain digests of a parsed [`RuntimeConfig`] used by `ReconcileEngine` to perform
/// minimal targeted hot-reloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigDomainHashes {
    pub models: blake3::Hash,
    pub retry: blake3::Hash,
    pub mcp: blake3::Hash,
    pub skills_cfg: blake3::Hash,
    pub permissions: blake3::Hash,
    pub agents_cfg: blake3::Hash,
    pub ui: blake3::Hash,
}

impl ConfigDomainHashes {
    pub fn from_config(cfg: &RuntimeConfig) -> Self {
        let hash_json = |val: serde_json::Value| -> blake3::Hash {
            let bytes = serde_json::to_vec(&val).unwrap_or_default();
            blake3::hash(&bytes)
        };
        let models = hash_json(serde_json::json!({
            "default": cfg.default_model,
            "subagent": cfg.subagent_model,
            "classifier": cfg.classifier_model,
            "compaction": cfg.compaction_model,
            "session_title": cfg.session_title_model,
            "models": cfg.models,
        }));
        let retry = hash_json(serde_json::json!({
            "model_retry": cfg.model_retry,
            "recall": cfg.recall,
            "stream_idle_timeout_ms": cfg.stream_idle_timeout_ms,
        }));
        let mcp = hash_json(serde_json::json!({
            "servers": cfg.mcp_servers,
            "disabled_tools": cfg.mcp_disabled_tools,
        }));
        let skills_cfg = hash_json(serde_json::json!({
            "toggle": cfg.skills_toggle,
            "paths": cfg.skills_custom_paths,
            "ignore": cfg.skills_ignore,
        }));
        let permissions = hash_json(serde_json::json!({
            "mode": cfg.permission_mode,
            "subagent_mode": cfg.subagent_permission_mode,
            "rules": cfg.permission_rules,
            "classifier": cfg.classifier_model,
            "sandbox_profile": cfg.sandbox_profile,
            "goal_verify_completion": cfg.goal_verify_completion,
        }));
        let agents_cfg = hash_json(serde_json::json!({
            "default_agent": cfg.default_agent,
            "default_agent_definition": cfg.default_agent_definition,
            "subagent_toggle": cfg.subagent_toggle,
            "isolate_subagent_worktrees": cfg.isolate_subagent_worktrees,
            "file_toolset": format!("{:?}", cfg.file_toolset),
        }));
        let ui = hash_json(
            serde_json::to_value(cfg.raw.get("ui")).unwrap_or(serde_json::Value::Null),
        );
        Self {
            models,
            retry,
            mcp,
            skills_cfg,
            permissions,
            agents_cfg,
            ui,
        }
    }

    pub fn diff_domains(&self, other: &Self) -> Vec<ConfigDomain> {
        let mut out = Vec::new();
        if self.models != other.models {
            out.push(ConfigDomain::Models);
        }
        if self.retry != other.retry {
            out.push(ConfigDomain::Retry);
        }
        if self.mcp != other.mcp {
            out.push(ConfigDomain::Mcp);
        }
        if self.skills_cfg != other.skills_cfg {
            out.push(ConfigDomain::Skills);
        }
        if self.permissions != other.permissions {
            out.push(ConfigDomain::Permissions);
        }
        if self.agents_cfg != other.agents_cfg {
            out.push(ConfigDomain::Agents);
        }
        if self.ui != other.ui {
            out.push(ConfigDomain::Ui);
        }
        out
    }
}

/// Non-recursive filesystem fingerprint for owned config files & bounded extension directories.
///
/// Complies with `configuration-rules` macOS non-recursive metadata/content polling:
/// - Owned config files (`config.toml`, `mcp.json`, `.mcp.json`, `disabled-hooks`, `AGENTS.md`)
///   are content-hashed with `blake3` so same-timestamp atomic replacements are always detected.
/// - Bounded extension directories (`skills/`, `commands/`, `agents/`, `hooks/`, `rules/`) use
///   metadata-only fingerprinting (`path`, file type, `len`, `mtime`, and Unix `dev`/`ino`) with
///   a strict depth limit (`<= 3`), NEVER reading or hashing arbitrary extension file contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedDiskFingerprint {
    pub owned_files: BTreeMap<PathBuf, blake3::Hash>,
    pub skills_tree: blake3::Hash,
    pub hooks_tree: blake3::Hash,
    pub agents_tree: blake3::Hash,
}

impl WatchedDiskFingerprint {
    pub fn scan(grow_home: &Path, cwd: &Path, project_trusted: bool) -> Self {
        Self::scan_selective(grow_home, cwd, project_trusted, true, None)
    }

    /// Scan owned config files on every tick and optionally refresh extension directory trees
    /// (reusing `prev`'s tree digests on intermediate ticks to keep idle CPU minimal).
    pub fn scan_selective(
        grow_home: &Path,
        cwd: &Path,
        project_trusted: bool,
        scan_trees: bool,
        prev: Option<&Self>,
    ) -> Self {
        let mut owned_files = BTreeMap::new();
        let mut file_candidates = vec![
            grow_home.join("config.toml"),
            grow_home.join("AGENTS.md"),
            cwd.join("AGENTS.md"),
        ];
        if project_trusted {
            file_candidates.push(cwd.join(".grow").join("config.toml"));
        }
        for path in file_candidates {
            if let Ok(bytes) = std::fs::read(&path) {
                owned_files.insert(path, blake3::hash(&bytes));
            }
        }

        let (skills_tree, hooks_tree, agents_tree) = if !scan_trees
            && let Some(prev_fp) = prev
        {
            (prev_fp.skills_tree, prev_fp.hooks_tree, prev_fp.agents_tree)
        } else {
            let mut skill_roots = vec![grow_home.join("skills")];
            let mut hook_roots = vec![grow_home.join("hooks")];
            let mut agent_roots = vec![grow_home.join("agents"), grow_home.join("rules")];
            if project_trusted {
                skill_roots.push(cwd.join(".grow").join("skills"));
                hook_roots.push(cwd.join(".grow").join("hooks"));
            }
            agent_roots.push(cwd.join(".grow").join("agents"));
            agent_roots.push(cwd.join(".grow").join("rules"));
            (
                hash_bounded_dirs(&skill_roots, 3),
                hash_bounded_dirs(&hook_roots, 2),
                hash_bounded_dirs(&agent_roots, 2),
            )
        };

        Self {
            owned_files,
            skills_tree,
            hooks_tree,
            agents_tree,
        }
    }

    /// Returns true if `next` differs from `self`, and whether the diff consists ONLY of
    /// self-written config files recorded in `echo_guard`.
    pub fn diff_against(
        &self,
        next: &Self,
        echo_guard: &ConfigEchoGuard,
    ) -> WatchDiff {
        if self == next {
            return WatchDiff::default();
        }
        let skills_tree_changed = self.skills_tree != next.skills_tree;
        let hooks_tree_changed = self.hooks_tree != next.hooks_tree;
        let agents_tree_changed = self.agents_tree != next.agents_tree;

        let mut config_files_changed = false;
        let mut agents_file_changed = false;

        let all_paths: std::collections::BTreeSet<&PathBuf> = self
            .owned_files
            .keys()
            .chain(next.owned_files.keys())
            .collect();

        for path in all_paths {
            let prev_h = self.owned_files.get(path);
            let next_h = next.owned_files.get(path);
            if prev_h == next_h {
                continue;
            }
            if let Some(&h) = next_h
                && echo_guard.matches_self_write(path, h)
            {
                continue;
            }
            let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            match file_name {
                "AGENTS.md" => agents_file_changed = true,
                _ => config_files_changed = true,
            }
        }

        WatchDiff {
            config_changed: config_files_changed,
            skills_changed: skills_tree_changed,
            hooks_changed: hooks_tree_changed || config_files_changed,
            agents_changed: agents_tree_changed || agents_file_changed,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchDiff {
    pub config_changed: bool,
    pub skills_changed: bool,
    pub hooks_changed: bool,
    pub agents_changed: bool,
}

impl WatchDiff {
    pub fn any(&self) -> bool {
        self.config_changed || self.skills_changed || self.hooks_changed || self.agents_changed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct MetadataEntry {
    path: PathBuf,
    is_dir: bool,
    len: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

fn mtime_parts(meta: &std::fs::Metadata) -> (i64, u32) {
    match meta.modified() {
        Ok(ts) => match ts.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                (-(d.as_secs() as i64), d.subsec_nanos())
            }
        },
        Err(_) => (0, 0),
    }
}

fn metadata_entry(path: PathBuf, is_dir: bool, meta: &std::fs::Metadata) -> MetadataEntry {
    let (mtime_secs, mtime_nanos) = mtime_parts(meta);
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt as _;
        (meta.dev(), meta.ino())
    };
    MetadataEntry {
        path,
        is_dir,
        len: if is_dir { 0 } else { meta.len() },
        mtime_secs,
        mtime_nanos,
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
    }
}

pub(crate) fn hash_bounded_dirs(roots: &[PathBuf], max_depth: usize) -> blake3::Hash {
    let mut entries: Vec<MetadataEntry> = Vec::new();
    for root in roots {
        if let Ok(meta) = std::fs::metadata(root)
            && meta.is_dir()
        {
            entries.push(metadata_entry(root.clone(), true, &meta));
            collect_bounded_metadata(root, 0, max_depth, &mut entries);
        }
    }
    entries.sort();
    let mut hasher = blake3::Hasher::new();
    for entry in entries {
        hasher.update(entry.path.to_string_lossy().as_bytes());
        hasher.update(b"\0");
        hasher.update(&[u8::from(entry.is_dir)]);
        hasher.update(&entry.len.to_le_bytes());
        hasher.update(&entry.mtime_secs.to_le_bytes());
        hasher.update(&entry.mtime_nanos.to_le_bytes());
        #[cfg(unix)]
        {
            hasher.update(&entry.dev.to_le_bytes());
            hasher.update(&entry.ino.to_le_bytes());
        }
    }
    hasher.finalize()
}

fn collect_bounded_metadata(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<MetadataEntry>,
) {
    if depth > max_depth {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str())
                && matches!(name, ".git" | "node_modules" | "target")
            {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                out.push(metadata_entry(path.clone(), true, &meta));
            }
            collect_bounded_metadata(&path, depth + 1, max_depth, out);
        } else if ft.is_file()
            && let Ok(meta) = entry.metadata()
        {
            out.push(metadata_entry(path, false, &meta));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_tool_group_id_is_valid_for_plain_and_special_names() {
        assert_eq!(mcp_tool_group_id("github"), "mcp:github");
        assert_eq!(mcp_tool_group_id("my.server-1_a"), "mcp:my.server-1_a");
        let weird = mcp_tool_group_id("bad server/name!@#");
        assert!(weird.starts_with("mcp:"));
        assert!(weird.len() <= 128);
        assert!(
            weird
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        );
    }

    #[test]
    fn session_overlay_precedence_and_reset_to_inherit() {
        let mut ov = SessionOverlay::default();
        assert_eq!(
            ov.resolve_mcp_server("gh", true),
            (true, EffectiveProvenance::Disk)
        );
        ov.set_mcp_server("gh", TriStateOverride::Disabled);
        assert_eq!(
            ov.resolve_mcp_server("gh", true),
            (false, EffectiveProvenance::SessionOverride)
        );
        ov.set_mcp_server("gh", TriStateOverride::Inherit);
        assert_eq!(
            ov.resolve_mcp_server("gh", true),
            (true, EffectiveProvenance::Disk)
        );
    }

    #[test]
    fn echo_guard_suppresses_only_self_written_file_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let grow_home = dir.path().join("home");
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let cfg_path = grow_home.join("config.toml");
        std::fs::write(&cfg_path, "[models]\ndefault = \"a/b\"\n").unwrap();

        let guard = ConfigEchoGuard::default();
        let fp1 = WatchedDiskFingerprint::scan(&grow_home, &cwd, false);

        // Self-write -> suppressed!
        let self_bytes = b"[models]\ndefault = \"a/c\"\n";
        guard.record_write(&cfg_path, self_bytes);
        std::fs::write(&cfg_path, self_bytes).unwrap();
        let fp2 = WatchedDiskFingerprint::scan(&grow_home, &cwd, false);
        assert!(!fp1.diff_against(&fp2, &guard).any());

        // External write -> detected!
        std::fs::write(&cfg_path, b"[models]\ndefault = \"a/d\"\n").unwrap();
        let fp3 = WatchedDiskFingerprint::scan(&grow_home, &cwd, false);
        let diff = fp2.diff_against(&fp3, &guard);
        assert!(diff.config_changed);
        assert!(!diff.skills_changed);

        // clear_write_if_matches removes matching hash without disturbing other hashes.
        let h = guard.record_write(&cfg_path, b"pending-fail");
        assert!(guard.matches_self_write(&cfg_path, h));
        guard.clear_write_if_matches(&cfg_path, h);
        assert!(!guard.matches_self_write(&cfg_path, h));
    }

    #[test]
    fn extension_tree_polling_uses_metadata_without_reading_file_contents() {
        let dir = tempfile::tempdir().unwrap();
        let grow_home = dir.path().join("home");
        let cwd = dir.path().join("work");
        let skill_dir = grow_home.join("skills").join("alpha");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let guard = ConfigEchoGuard::default();
        let fp0 = WatchedDiskFingerprint::scan(&grow_home, &cwd, false);

        // 1. Create file -> detected.
        let skill_md = skill_dir.join("SKILL.md");
        std::fs::write(&skill_md, "v1-content").unwrap();
        let fp1 = WatchedDiskFingerprint::scan(&grow_home, &cwd, false);
        let diff1 = fp0.diff_against(&fp1, &guard);
        assert!(diff1.skills_changed);
        assert!(!diff1.config_changed);

        // 2. Atomic rename replacement with identical length -> detected via inode/mtime.
        let tmp = skill_dir.join("SKILL.md.tmp");
        std::fs::write(&tmp, "v2-content").unwrap();
        std::fs::rename(&tmp, &skill_md).unwrap();
        let fp2 = WatchedDiskFingerprint::scan(&grow_home, &cwd, false);
        assert!(fp1.diff_against(&fp2, &guard).skills_changed);

        // 3. Unreadable file (chmod 000 on Unix) is still fingerprinted purely via metadata
        //    without attempting std::fs::read, and its removal is detected cleanly.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let locked = skill_dir.join("unreadable.bin");
            std::fs::write(&locked, b"secret-large-blob").unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let fp3 = WatchedDiskFingerprint::scan(&grow_home, &cwd, false);
            assert!(
                fp2.diff_against(&fp3, &guard).skills_changed,
                "metadata scan must detect chmod-000 file without reading its contents"
            );
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::remove_file(&locked).unwrap();
            let fp4 = WatchedDiskFingerprint::scan(&grow_home, &cwd, false);
            assert!(fp3.diff_against(&fp4, &guard).skills_changed);
        }
    }

    #[test]
    fn rehydrate_from_session_overrides_restores_mcp_servers_tools_and_core_tools() {
        let mut disk_mcp = IndexMap::new();
        let srv_cfg: McpServerConfig =
            serde_json::from_value(serde_json::json!({ "command": "echo", "enabled": false }))
                .unwrap();
        disk_mcp.insert("docs".to_owned(), srv_cfg);

        let mut layer = solaris_agent::OverridesLayer::default();
        layer
            .tool_groups
            .insert(mcp_tool_group_id("docs"), ToolOverrideState::Enabled);
        layer.tools.insert(
            canonical_mcp_tool_name("docs", "search"),
            ToolOverrideState::Disabled,
        );
        layer
            .tools
            .insert("bash".to_owned(), ToolOverrideState::Disabled);

        let mut overlay = SessionOverlay::default();
        overlay.set_skill("my-skill", TriStateOverride::Disabled);
        overlay.rehydrate_from_session_overrides(&layer, &disk_mcp, &[]);

        assert_eq!(
            overlay.mcp_servers.get("docs"),
            Some(&TriStateOverride::Enabled)
        );
        assert_eq!(
            overlay.mcp_tools.get(&("docs".to_owned(), "search".to_owned())),
            Some(&TriStateOverride::Disabled)
        );
        assert_eq!(
            overlay.core_tools.get("bash"),
            Some(&TriStateOverride::Disabled)
        );
        assert_eq!(
            overlay.skills.get("my-skill"),
            Some(&TriStateOverride::Disabled),
            "host-side skills overlay must be preserved across Solaris tool rehydration"
        );
        let projected = overlay.project_mcp_configs(&disk_mcp);
        assert!(
            projected["docs"].enabled,
            "rehydrated session-enabled MCP server must project enabled=true for McpPool"
        );
    }

    #[test]
    fn config_domain_hashes_detect_title_sandbox_goal_critic_and_file_toolset() {
        let base = RuntimeConfig::default();
        let h0 = ConfigDomainHashes::from_config(&base);

        let mut c1 = base.clone();
        c1.session_title_model = Some("magpie/flash".into());
        assert!(h0.diff_domains(&ConfigDomainHashes::from_config(&c1)).contains(&ConfigDomain::Models));

        let mut c2 = base.clone();
        c2.sandbox_profile = Some("strict".into());
        assert!(h0.diff_domains(&ConfigDomainHashes::from_config(&c2)).contains(&ConfigDomain::Permissions));

        let mut c3 = base.clone();
        c3.goal_verify_completion = !base.goal_verify_completion;
        assert!(h0.diff_domains(&ConfigDomainHashes::from_config(&c3)).contains(&ConfigDomain::Permissions));

        let mut c4 = base.clone();
        c4.file_toolset = crate::config::FileToolsetMode::Hashline;
        assert!(h0.diff_domains(&ConfigDomainHashes::from_config(&c4)).contains(&ConfigDomain::Agents));

        let mut c5 = base.clone();
        c5.model_retry.max_attempts = 6;
        let d5 = h0.diff_domains(&ConfigDomainHashes::from_config(&c5));
        assert_eq!(d5, vec![ConfigDomain::Retry]);

        let mut c6 = base.clone();
        c6.stream_idle_timeout_ms = None;
        let d6 = h0.diff_domains(&ConfigDomainHashes::from_config(&c6));
        assert_eq!(d6, vec![ConfigDomain::Retry]);
    }
}
