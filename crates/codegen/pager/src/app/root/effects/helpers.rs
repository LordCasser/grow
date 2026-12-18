//! Shared helpers, TOML setting persistence, multimodal attachment loading,
//! and session-list conversion for [`super::execute`].

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use grow_runtime::storage::SessionListEntry;
use grow_runtime::ui_settings::{persist_models_default, persist_user_toml_setting};
use solaris_agent::ContentPart;
use tokio::task::JoinSet;

use super::actions::TaskResult;
use crate::event_model;

pub(super) const STATUS_RPC_MAX_IN_FLIGHT_TARGETS: usize = 8;
pub(super) const CLIPBOARD_PROBE_TIMEOUT_SECS: u64 = 10;
pub(super) const SESSION_SEARCH_DEBOUNCE_MS: u64 = 250;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum StatusRpcKind {
    Prompt,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StatusRpcTarget {
    kind: StatusRpcKind,
    session_id: String,
    prompt_id: Option<String>,
}

static STATUS_RPC_TARGETS: std::sync::LazyLock<Mutex<HashSet<StatusRpcTarget>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

pub(crate) fn prompt_status_rpc_in_flight(session_id: &str, prompt_id: Option<&str>) -> bool {
    let target = StatusRpcTarget {
        kind: StatusRpcKind::Prompt,
        session_id: session_id.to_owned(),
        prompt_id: prompt_id.map(str::to_owned),
    };
    STATUS_RPC_TARGETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&target)
}

pub(crate) fn status_rpc_capacity_available() -> bool {
    STATUS_RPC_TARGETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len()
        < STATUS_RPC_MAX_IN_FLIGHT_TARGETS
}

fn file_uri_from_path(path: &Path) -> Option<String> {
    let canonical = dunce::canonicalize(path).ok()?;
    let path_str = canonical.to_str()?;
    if path_str.starts_with('/') {
        Some(format!("file://{path_str}"))
    } else {
        Some(format!("file:///{}", path_str.replace('\\', "/")))
    }
}

/// Snapshot only explicit attachments. All file lengths and the aggregate
/// Base64 budget are checked before reading/encoding the first image.
pub(super) fn append_prompt_images(
    mut blocks: Vec<event_model::ContentBlock>,
    images: &[crate::prompt_images::PastedImage],
) -> Result<Vec<event_model::ContentBlock>, String> {
    use base64::Engine as _;
    use std::io::Read as _;
    const MAX_RAW_BYTES: u64 = 50_000_000;
    const MAX_ENCODED_BYTES: u64 = 64 * 1024 * 1024;
    if images.len() > 16 {
        return Err("Too many input images (maximum 16).".into());
    }
    let mut total = 0;
    let mut sources = Vec::with_capacity(images.len());
    for image in images {
        let file = if image.encoded_bytes.is_some() {
            None
        } else {
            let path = image.session_image_path.as_ref().ok_or_else(|| {
                format!(
                    "Image {} has no saved data; reattach it.",
                    image.display_number
                )
            })?;
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
            }
            Some(options.open(path).map_err(|_| {
                format!(
                    "Image {} could not be opened; reattach it.",
                    image.display_number
                )
            })?)
        };
        let length = match &file {
            Some(file) => {
                let meta = file.metadata().map_err(|error| error.to_string())?;
                if !meta.is_file() {
                    return Err("Input image is not a regular file.".into());
                }
                meta.len()
            }
            None => image.encoded_bytes.as_ref().expect("checked above").len() as u64,
        };
        if length == 0 || length > MAX_RAW_BYTES {
            return Err(format!(
                "Image {} exceeds the attachment byte limit or is empty.",
                image.display_number
            ));
        }
        total += length.div_ceil(3) * 4 + 1024;
        if total > MAX_ENCODED_BYTES {
            return Err("Input images exceed the total encoded byte limit.".into());
        }
        sources.push((file, length));
    }
    for (image, (file, length)) in images.iter().zip(sources) {
        let bytes = match file {
            Some(file) => {
                let mut bytes = Vec::new();
                file.take(length + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|error| error.to_string())?;
                if bytes.len() as u64 != length {
                    return Err(format!(
                        "Image {} changed during loading; reattach it.",
                        image.display_number
                    ));
                }
                std::borrow::Cow::Owned(bytes)
            }
            None => {
                std::borrow::Cow::Borrowed(image.encoded_bytes.as_deref().expect("checked above"))
            }
        };
        let uri = image
            .session_image_path
            .as_ref()
            .or(image.source_path.as_ref())
            .and_then(|path| file_uri_from_path(path));
        blocks.push(event_model::ContentBlock::Image(
            event_model::ImageContent::new(
                base64::engine::general_purpose::STANDARD.encode(&bytes),
                image.mime_type.clone(),
            )
            .uri(uri),
        ));
    }
    Ok(blocks)
}

/// Convert protocol [`event_model::ContentBlock`]s into `solaris_agent::ContentPart`s.
pub(super) fn blocks_to_content_parts(blocks: &[event_model::ContentBlock]) -> Vec<ContentPart> {
    let mut parts = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            event_model::ContentBlock::Text(t) => {
                parts.push(ContentPart::Text {
                    text: t.text.clone(),
                });
            }
            event_model::ContentBlock::Image(img) => {
                parts.push(ContentPart::Image {
                    data: img.data.clone(),
                    media_type: img.mime_type.clone(),
                });
            }
            event_model::ContentBlock::Audio(_) => {}
            event_model::ContentBlock::ResourceLink(link) => {
                parts.push(ContentPart::Text {
                    text: format!("[{}]({})", link.name, link.uri),
                });
            }
            event_model::ContentBlock::Resource(res) => {
                if let Some(ref text) = res.text {
                    parts.push(ContentPart::Text { text: text.clone() });
                }
            }
        }
    }
    parts
}

/// Extract explicit `/skill` invocation metadata (`grow/skillSelection`) attached to text
/// blocks by [`crate::slash::host_command`] / [`crate::app::root::dispatch::prompt`] so the
/// host runtime expands `SKILL.md` (`$ARGUMENTS`, `${GROW_SKILL_DIR}`, etc.) before dispatch.
pub(super) fn extract_explicit_skill_selections(
    blocks: &[event_model::ContentBlock],
) -> Vec<grow_runtime::ExplicitSkillSelection> {
    let mut out = Vec::new();
    for block in blocks {
        let event_model::ContentBlock::Text(t) = block else {
            continue;
        };
        let Some(sel) = t
            .meta
            .as_ref()
            .and_then(|m| m.get("grow/skillSelection"))
        else {
            continue;
        };
        let name = sel
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let path = sel
            .get("path")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if name.is_empty() && path.is_empty() {
            continue;
        }
        let plugin_name = sel
            .get("plugin_name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        out.push(grow_runtime::ExplicitSkillSelection {
            name,
            path,
            plugin_name,
            raw_text: t.text.clone(),
        });
    }
    out
}

fn is_disk_full_error(raw: &str) -> bool {
    raw.contains(fast_worktree::OUT_OF_DISK_CONTEXT)
        || raw.contains(fast_worktree::ENOSPC_OS_MESSAGE)
        || raw.contains("Disk quota exceeded")
        || raw.contains("Out of disk space")
}

/// Sanitize an error string before showing it to the user.
pub(crate) fn sanitize_user_error(raw: &str) -> String {
    if is_disk_full_error(raw) {
        return fast_worktree::ENOSPC_OS_MESSAGE.to_string();
    }
    static REPLACEMENTS: &[(&str, &str)] = &[
        ("cli-chat-proxy", "server"),
        ("cli_chat_proxy", "server"),
        ("inference-api", "server"),
        ("inference_api", "server"),
        ("research-api", "server"),
        ("research_api", "server"),
        ("grow-code-backend", "server"),
        ("ACP error:", "error:"),
        ("ACP request failed:", "request failed:"),
        ("JSON-RPC error", "request error"),
        ("acp_send", "request"),
        ("ExtRequest", "request"),
        ("ExtNotification", "notification"),
        ("Authentication required: ", ""),
        ("Authentication failed: ", ""),
    ];
    let mut result = raw.to_string();
    for (pattern, replacement) in REPLACEMENTS {
        result = result.replace(pattern, replacement);
    }
    if result.chars().count() > 200 {
        let truncated: String = result.chars().take(180).collect();
        result = format!("{truncated}...");
    }
    result
}

/// Session creation flags passed from CLI → AppView → effects.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionFlags {
    pub agent_override: Option<serde_json::Value>,
    pub permission_mode: grow_runtime::PermissionMode,
}

#[derive(Default)]
pub(crate) struct EffectMeta;

/// Convert a `grow_runtime::storage::SessionListEntry` into a [`SessionPickerEntry`].
pub(super) fn session_list_entry_to_picker_entry(
    entry: &SessionListEntry,
) -> Option<crate::app::root::SessionPickerEntry> {
    use crate::app::root::SessionPickerEntry;
    let now = chrono::Utc::now();
    let cutoff = now - chrono::Duration::days(30);
    let updated_at = chrono::DateTime::from_timestamp_millis(entry.meta.updated_at_ms)?;
    if updated_at < cutoff {
        return None;
    }
    let created_at =
        chrono::DateTime::from_timestamp_millis(entry.meta.created_at_ms).unwrap_or(updated_at);
    let summary = entry
        .meta
        .resolved_title()
        .and_then(crate::views::session_title::clean_single_line_session_title)?;
    let cwd_str = entry.meta.cwd.clone();
    let repo_name = crate::views::session_picker::repo_name_from_cwd(&cwd_str);
    Some(SessionPickerEntry {
        id: entry.meta.id.clone(),
        summary,
        updated_at,
        created_at,
        cwd: cwd_str,
        hostname: None,
        model_id: entry.meta.model.clone(),
        num_messages: 0,
        last_active_at: Some(updated_at),
        branch: entry.meta.worktree_branch.clone(),
        repo_name,
        worktree_label: entry.meta.worktree_branch.clone(),
        card_detail: None,
    })
}

/// Convert a [`SessionPickerEntry`] into a [`RosterEntry`].
pub(super) fn session_picker_entry_to_roster(
    e: &crate::app::root::SessionPickerEntry,
) -> crate::app::roster::RosterEntry {
    use crate::app::roster::{RosterActivity, RosterEntry, RosterOrigin};
    let last_change = e.last_active_at.unwrap_or(e.updated_at);
    RosterEntry {
        session_id: e.id.clone(),
        title: Some(e.summary.clone()).filter(|s| !s.trim().is_empty()),
        cwd: e.cwd.clone(),
        is_worktree: e.worktree_label.is_some(),
        model_id: e.model_id.clone(),
        permission_mode: diagnostics::enums::PermissionMode::Ask,
        activity: RosterActivity::Dormant,
        resident: false,
        last_change_unix_ms: last_change.timestamp_millis(),
        origin: RosterOrigin {
            kind: "local".into(),
            host: e.hostname.clone(),
        },
    }
}

/// Convert a `SessionListEntry` directly into a `RosterEntry`, reflecting OS volume locks.
pub(super) fn session_list_entry_to_roster(
    entry: &SessionListEntry,
) -> crate::app::roster::RosterEntry {
    use crate::app::roster::{RosterActivity, RosterEntry, RosterOrigin};
    let perm = match entry.meta.permission_mode {
        grow_runtime::PermissionMode::Ask => diagnostics::enums::PermissionMode::Ask,
        grow_runtime::PermissionMode::Auto => diagnostics::enums::PermissionMode::Auto,
        grow_runtime::PermissionMode::AlwaysApprove => {
            diagnostics::enums::PermissionMode::AlwaysApprove
        }
    };
    RosterEntry {
        session_id: entry.meta.id.clone(),
        title: entry
            .meta
            .resolved_title()
            .and_then(crate::views::session_title::clean_single_line_session_title),
        cwd: entry.meta.cwd.clone(),
        is_worktree: entry.meta.worktree_path.is_some() || entry.meta.worktree_branch.is_some(),
        model_id: entry.meta.model.clone(),
        permission_mode: perm,
        activity: RosterActivity::Dormant,
        resident: false,
        last_change_unix_ms: entry.meta.updated_at_ms,
        origin: RosterOrigin {
            kind: "local".into(),
            host: None,
        },
    }
}

/// Map CWD session entries to picker entries first, falling back to global entries only
/// when zero titled picker entries remain in the current directory.
#[cfg(test)]
pub(super) fn map_picker_entries_with_cwd_fallback(
    cwd_entries: &[SessionListEntry],
    load_all: impl FnOnce() -> Result<Vec<SessionListEntry>, String>,
) -> Result<(Vec<crate::app::root::SessionPickerEntry>, super::actions::ListScope), String> {
    let cwd_mapped: Vec<_> = cwd_entries
        .iter()
        .filter_map(session_list_entry_to_picker_entry)
        .take(30)
        .collect();
    if !cwd_mapped.is_empty() {
        return Ok((cwd_mapped, super::actions::ListScope::Cwd));
    }
    let all_entries = load_all()?;
    let mapped = all_entries
        .iter()
        .filter_map(session_list_entry_to_picker_entry)
        .take(30)
        .collect();
    Ok((mapped, super::actions::ListScope::All))
}

pub(super) async fn map_picker_entries_with_cwd_fallback_async<F, Fut>(
    cwd_entries: &[SessionListEntry],
    load_all: F,
) -> Result<(Vec<crate::app::root::SessionPickerEntry>, super::actions::ListScope), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Vec<SessionListEntry>, String>>,
{
    let cwd_mapped: Vec<_> = cwd_entries
        .iter()
        .filter_map(session_list_entry_to_picker_entry)
        .take(30)
        .collect();
    if !cwd_mapped.is_empty() {
        return Ok((cwd_mapped, super::actions::ListScope::Cwd));
    }
    let all_entries = load_all().await?;
    let mapped = all_entries
        .iter()
        .filter_map(session_list_entry_to_picker_entry)
        .take(30)
        .collect();
    Ok((mapped, super::actions::ListScope::All))
}

/// Project deep-search hits while omitting untitled/empty sessions, cleaning single-line
/// summaries, and falling back blank `last_prompt` snippets to `goal_state.objective`.
pub(super) fn map_deep_search_hits(
    entries: Vec<SessionListEntry>,
) -> Vec<grow_runtime::types::SearchSessionHit> {
    entries
        .into_iter()
        .filter_map(|entry| {
            let summary = entry
                .meta
                .resolved_title()
                .and_then(crate::views::session_title::clean_single_line_session_title)?;
            let updated_at = chrono::DateTime::from_timestamp_millis(entry.meta.updated_at_ms)
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_default();
            let snippet = crate::views::session_title::session_search_snippet(&entry.meta);
            Some(grow_runtime::types::SearchSessionHit {
                session_id: entry.meta.id,
                cwd: entry.meta.cwd,
                summary,
                updated_at,
                score: 1.0,
                matched_fields: vec!["content".into()],
                snippet,
            })
        })
        .take(20)
        .collect()
}

/// Persist a TUI setting atomically to `$GROW_HOME/config.toml` via `grow_runtime::ui_settings`.
pub(crate) async fn persist_setting(
    key: crate::settings::SettingKey,
    value: crate::settings::SettingValue,
) -> Result<(), String> {
    use crate::settings::SettingValue;
    fn kind_mismatch(key: &str, expected: &str, got: &SettingValue) -> String {
        format!("persist_setting({key}) expected {expected}, got {got:?}")
    }
    let expect_bool = |v: &SettingValue| -> Result<bool, String> {
        match v {
            SettingValue::Bool(b) => Ok(*b),
            _ => Err(kind_mismatch(key, "Bool", v)),
        }
    };
    let expect_int = |v: &SettingValue| -> Result<i64, String> {
        match v {
            SettingValue::Int(i) => Ok(*i),
            _ => Err(kind_mismatch(key, "Int", v)),
        }
    };
    let expect_enum = |v: &SettingValue| -> Result<&'static str, String> {
        match v {
            SettingValue::Enum(s) => Ok(*s),
            _ => Err(kind_mismatch(key, "Enum", v)),
        }
    };
    let expect_string = |v: &SettingValue| -> Result<String, String> {
        match v {
            SettingValue::String(s) => Ok(s.clone()),
            _ => Err(kind_mismatch(key, "String", v)),
        }
    };

    match key {
        "permission_mode" => {
            let canonical = expect_enum(&value)?;
            if crate::app::actions::PermissionModeKind::from_canonical(canonical).is_none() {
                return Err(format!("invalid default permission mode: {canonical}"));
            }
            persist_user_toml_setting(&["ui", "permission_mode"], toml_edit::Value::from(canonical))
                .await
        }
        "subagents.permission_mode" => {
            let canonical = expect_enum(&value)?;
            if crate::settings::parse_subagent_permission_mode(canonical).is_none() {
                return Err(format!("invalid subagent permission mode: {canonical}"));
            }
            persist_user_toml_setting(
                &["subagents", "permission_mode"],
                toml_edit::Value::from(canonical),
            )
            .await
        }
        "default_model" => {
            let s = expect_string(&value)?;
            persist_models_default(&s).await
        }
        "fork_secondary_model" => {
            let s = expect_string(&value)?;
            persist_user_toml_setting(&["ui", "fork_secondary_model"], toml_edit::Value::from(s))
                .await
        }
        "respect_manual_folds" => {
            let b = expect_bool(&value)?;
            tokio::task::spawn_blocking(move || crate::appearance::persist_respect_manual_folds(b))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())
        }
        "edit_expanded_by_default" => {
            let b = expect_bool(&value)?;
            tokio::task::spawn_blocking(move || {
                crate::appearance::persist_edit_expanded_by_default(b)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
        }
        "compact_mode"
        | "show_timestamps"
        | "page_flip_on_send"
        | "combine_queued_prompts"
        | "show_timeline"
        | "simple_mode"
        | "invert_scroll"
        | "display_refresh_auto_cadence"
        | "vim_mode"
        | "remember_tool_approvals"
        | "show_thinking_blocks"
        | "group_tool_verbs"
        | "prompt_suggestions"
        | "show_model_provider"
        | "show_tips"
        | "auto_update" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(&["ui", key], toml_edit::Value::from(b)).await
        }
        "contextual_hints.undo" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(&["ui", "contextual_hints", "undo"], toml_edit::Value::from(b))
                .await
        }
        "contextual_hints.plan_mode" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(
                &["ui", "contextual_hints", "plan_mode"],
                toml_edit::Value::from(b),
            )
            .await
        }
        "contextual_hints.image_input" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(
                &["ui", "contextual_hints", "image_input"],
                toml_edit::Value::from(b),
            )
            .await
        }
        "contextual_hints.send_now" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(
                &["ui", "contextual_hints", "send_now"],
                toml_edit::Value::from(b),
            )
            .await
        }
        "contextual_hints.small_screen" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(
                &["ui", "contextual_hints", "small_screen"],
                toml_edit::Value::from(b),
            )
            .await
        }
        "contextual_hints.word_select" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(
                &["ui", "contextual_hints", "word_select"],
                toml_edit::Value::from(b),
            )
            .await
        }
        "contextual_hints.ssh_wrap" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(
                &["ui", "contextual_hints", "ssh_wrap"],
                toml_edit::Value::from(b),
            )
            .await
        }
        "toolset.ask_user_question.allow_non_blocking" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(
                &["toolset", "ask_user_question", "allow_non_blocking"],
                toml_edit::Value::from(b),
            )
            .await
        }
        "toolset.ask_user_question.timeout_enabled" => {
            let b = expect_bool(&value)?;
            persist_user_toml_setting(
                &["toolset", "ask_user_question", "timeout_enabled"],
                toml_edit::Value::from(b),
            )
            .await
        }
        "theme"
        | "auto_dark_theme"
        | "auto_light_theme"
        | "scroll_mode"
        | "default_selected_permission"
        | "cancel_subagents_on_turn_cancel"
        | "keep_text_selection"
        | "render_mermaid"
        | "hunk_tracker_mode"
        | "screen_mode" => {
            let s = expect_enum(&value)?;
            persist_user_toml_setting(&["ui", key], toml_edit::Value::from(s)).await
        }
        "scroll_speed" | "scroll_lines" | "max_thoughts_width" => {
            let i = expect_int(&value)?;
            persist_user_toml_setting(&["ui", key], toml_edit::Value::from(i)).await
        }
        other => Err(format!("unknown setting key for persist: `{other}`")),
    }
}

pub(super) fn persist_hint(
    tasks: &mut JoinSet<TaskResult>,
    key: &'static str,
    value: impl Into<serde_json::Value> + Send + 'static,
    what: &'static str,
) {
    let val = value.into();
    tasks.spawn(async move {
        let res = tokio::task::spawn_blocking(move || config::ui_state::set_hint(key, val)).await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("failed to persist {what}: {e}"),
            Err(e) => tracing::warn!("failed to join {what} persist task: {e}"),
        }
        TaskResult::CancelComplete
    });
}

pub(super) const _UNUSED_DURATION: Duration = Duration::from_secs(0);

#[cfg(test)]
mod tests {
    use super::*;
    use grow_runtime::{GoalState, storage::GrowSessionMeta};
    use std::path::{Path, PathBuf};

    fn entry_with_meta(meta: GrowSessionMeta) -> SessionListEntry {
        let id = meta.id.clone();
        SessionListEntry {
            meta,
            volume_dir: PathBuf::from(format!("/tmp/sessions/{id}")),
        }
    }

    #[test]
    fn picker_and_roster_filter_empty_sessions_and_clean_goal_and_multiline_titles() {
        // 1. Truly empty untitled session is omitted from picker and has title = None on roster.
        let empty = entry_with_meta(GrowSessionMeta::new("s-empty", Path::new("/ws")));
        assert!(session_list_entry_to_picker_entry(&empty).is_none());
        assert_eq!(session_list_entry_to_roster(&empty).title, None);

        // 2. Poisoned "Untitled session" is treated identically to empty.
        let mut poisoned_meta = GrowSessionMeta::new("s-poisoned", Path::new("/ws"));
        poisoned_meta.title = Some("Untitled session".into());
        let poisoned = entry_with_meta(poisoned_meta);
        assert!(session_list_entry_to_picker_entry(&poisoned).is_none());
        assert_eq!(session_list_entry_to_roster(&poisoned).title, None);

        // 3. Goal-only multi-line session resolves to a clean single-line summary.
        let mut goal_meta = GrowSessionMeta::new("s-goal", Path::new("/ws"));
        goal_meta.goal_state = Some(GoalState::new("Ship OpenSpec\n  multi-line goal", None));
        let goal = entry_with_meta(goal_meta);
        let picker = session_list_entry_to_picker_entry(&goal).expect("goal session must appear");
        assert_eq!(picker.summary, "Ship OpenSpec multi-line goal");
        assert_eq!(
            session_list_entry_to_roster(&goal).title.as_deref(),
            Some("Ship OpenSpec multi-line goal")
        );

        // 4. Image-only session (`last_prompt = Some("[1 attached image(s)]")`) stays visible.
        let mut img_meta = GrowSessionMeta::new("s-img", Path::new("/ws"));
        img_meta.last_prompt = Some("[1 attached image(s)]".into());
        let img = entry_with_meta(img_meta);
        let img_picker =
            session_list_entry_to_picker_entry(&img).expect("image-only session must appear");
        assert_eq!(img_picker.summary, "[1 attached image(s)]");
        assert_eq!(
            session_list_entry_to_roster(&img).title.as_deref(),
            Some("[1 attached image(s)]")
        );

        // 5. Deep-search projection omits empty/poisoned sessions, cleans multi-line summaries,
        //    and falls back blank `last_prompt` snippets to `goal_state.objective`.
        let mut blank_lp_goal_meta = GrowSessionMeta::new("s-blank-lp", Path::new("/ws"));
        blank_lp_goal_meta.last_prompt = Some("   ".into());
        blank_lp_goal_meta.goal_state =
            Some(GoalState::new("Goal behind\n  blank last_prompt", None));
        let hits = map_deep_search_hits(vec![
            empty.clone(),
            poisoned.clone(),
            entry_with_meta(blank_lp_goal_meta),
        ]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, "s-blank-lp");
        assert_eq!(hits[0].summary, "Goal behind blank last_prompt");
        assert_eq!(
            hits[0].snippet.as_deref(),
            Some("Goal behind blank last_prompt")
        );

        // 6. CWD-to-All fallback triggers when CWD contains only empty/poisoned sessions.
        let (picked, scope) = map_picker_entries_with_cwd_fallback(&[empty, poisoned], || {
            Ok(vec![goal.clone()])
        })
        .unwrap();
        assert_eq!(scope, crate::app::root::effects::ListScope::All);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].id, "s-goal");
    }
}
