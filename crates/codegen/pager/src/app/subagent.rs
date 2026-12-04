//! Subagent business types and child history projection over Solaris v3 volumes.
//!
//! Tracking state for spawned child conversations. [`SubagentInfo`] is the single
//! source of truth — used by both the subagent pane (display) and the
//! permission view (provenance labels).
mod seed_history;
pub(crate) use seed_history::*;

use std::sync::Arc;
use std::time::Instant;

use grow_runtime::ReasoningEffort;
use grow_runtime::events::SubagentEntry;

use crate::transcript_projection::{TranscriptProjection, TranscriptSnapshot};

/// Enriched subagent tracking info.
///
/// Keyed by `child_session_id` (`conversation_id` in Solaris v3) in
/// `AgentSession::subagent_sessions`.
#[derive(Debug, Clone)]
pub struct SubagentInfo {
    pub subagent_id: Arc<str>,
    pub child_session_id: Arc<str>,
    /// Parent conversation ID (`"main"` for direct children, or another child's
    /// `conversation_id` for nested delegation).
    pub parent_id: Option<Arc<str>>,
    pub description: Arc<str>,
    pub subagent_type: Arc<str>,
    pub model: Option<Arc<str>>,
    pub reasoning_effort: Option<ReasoningEffort>,
    /// "new", "forked", or "resumed".
    pub context_source: Option<Arc<str>>,
    pub resumed_from: Option<Arc<str>>,
    /// "read-only", "read-write", "execute", or "all".
    pub capability_mode: Option<Arc<str>>,
    /// Requested child decision route (`ask`, `auto`, `always-approve`, or
    /// `follow`).
    pub permission_mode: Option<Arc<str>>,
    /// Effective mode at spawn.
    pub effective_permission_mode: Option<Arc<str>>,
    /// Whether the context was normalized into `<background_context>`.
    pub context_normalized: bool,
    pub parent_prompt_id: Option<Arc<str>>,
    pub started_at: Instant,
    /// Wall-clock time of the most recent progress or completion update.
    pub last_progress_at: Instant,
    pub finished: bool,
    /// "completed", "failed", or "cancelled".
    pub status: Option<Arc<str>>,
    pub error: Option<Arc<str>>,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: Option<u64>,
    pub tool_calls: Option<u32>,
    pub turns: Option<u32>,
    pub turn_count: Option<u32>,
    pub tool_call_count: Option<u32>,
    pub tokens_used: Option<u64>,
    pub context_window_tokens: Option<u64>,
    /// 0-100.
    pub context_usage_pct: Option<u8>,
    pub tools_used: Vec<Arc<str>>,
    pub error_count: Option<u32>,
    /// Live activity label ("Thinking", "Running: cargo build").
    pub activity_label: Option<String>,
    /// Current Solaris `TaskBoard` active headline (kept distinct from generic streaming labels).
    pub active_headline: Option<String>,
    /// Aggregated Solaris `TaskBoard` counts for this conversation (rendered in `TasksPane`).
    pub task_board_counts: crate::views::todo_pane::TodoCounts,
    /// Last applied Solaris `TaskBoard.rev` for monotonic live-event ordering.
    pub task_board_rev: Option<u64>,
    /// Affects scrollback rendering (background shows "started:"/"completed:").
    pub is_background: bool,
    /// Set on kill request, cleared on finish.
    pub pending_kill: bool,
    /// When the kill request was sent.
    pub kill_requested_at: Option<Instant>,
    /// Set on spawn, updated on finish.
    pub scrollback_entry_id: Option<crate::scrollback::entry::EntryId>,
    pub prompt: Option<Arc<str>>,
    pub child_cwd: Option<Arc<str>>,
    pub worktree_path: Option<Arc<str>>,
    /// Full durable replay is unnecessary while the live transcript is resident.
    pub child_updates_replayed: bool,
    /// The terminal delegation has no verified child transcript to open.
    pub history_unavailable: bool,
    /// Last child `turn_id` finalized via `RuntimeEvent::TurnCompleted`,
    /// preventing duplicate parent completion cards and child `Worked for` footers.
    pub last_finalized_turn_id: Option<Arc<str>>,
}

impl SubagentInfo {
    /// Construct from a `grow_runtime::events::SubagentEntry` snapshot item.
    pub fn from_runtime_entry(entry: &SubagentEntry) -> Self {
        let now = Instant::now();
        let finished = matches!(
            entry.lifecycle.as_str(),
            "idle" | "closed" | "completed" | "failed" | "cancelled" | "terminated"
        );
        let status = if finished {
            Some(Arc::from(match entry.lifecycle.as_str() {
                "idle" | "closed" => "completed",
                other => other,
            }))
        } else {
            None
        };
        let active_headline = entry
            .active_headline
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let activity_label = if finished {
            None
        } else {
            entry.phase.as_deref().and_then(|phase| match phase {
                "idle" | "Idle" | "" => None,
                "thinking" | "sampling" | "Sampling" => Some("Thinking".to_owned()),
                "executing_tools" | "tool" | "ExecutingTools" => Some("Running tool".to_owned()),
                other => Some(other.to_owned()),
            })
        };
        let task_board_counts = crate::views::todo_pane::TodoCounts::from_items(&entry.todos);
        let task_board_rev = entry.task_board_rev;
        let normalized_profile = entry
            .profile_id
            .trim()
            .strip_prefix("agent:")
            .unwrap_or(entry.profile_id.trim())
            .replace("__", "/");
        let subagent_type = if normalized_profile.is_empty() {
            "conversation".to_owned()
        } else {
            normalized_profile
        };
        let description = entry
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                entry
                    .active_headline
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if subagent_type == "conversation" {
                    entry.conversation_id.clone()
                } else {
                    String::new()
                }
            });
        let model = entry
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Arc::from);
        let reasoning_effort = entry
            .effort
            .as_deref()
            .and_then(grow_runtime::config::parse_reasoning_effort);
        let prompt = entry
            .initial_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(Arc::from);
        let parent_id = entry
            .parent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Arc::from);
        Self {
            subagent_id: Arc::from(entry.conversation_id.as_str()),
            child_session_id: Arc::from(entry.conversation_id.as_str()),
            parent_id,
            description: Arc::from(description.as_str()),
            subagent_type: Arc::from(subagent_type.as_str()),
            model,
            reasoning_effort,
            context_source: None,
            resumed_from: None,
            capability_mode: None,
            permission_mode: None,
            effective_permission_mode: None,
            context_normalized: false,
            parent_prompt_id: None,
            started_at: now,
            last_progress_at: now,
            finished,
            status,
            error: None,
            duration_ms: None,
            tool_calls: None,
            turns: None,
            turn_count: None,
            tool_call_count: None,
            tokens_used: None,
            context_window_tokens: None,
            context_usage_pct: None,
            tools_used: Vec::new(),
            error_count: None,
            activity_label,
            active_headline,
            task_board_counts,
            task_board_rev,
            is_background: false,
            pending_kill: false,
            kill_requested_at: None,
            scrollback_entry_id: None,
            prompt,
            child_cwd: entry.worktree_path.as_deref().map(Arc::from),
            worktree_path: entry.worktree_path.as_deref().map(Arc::from),
            child_updates_replayed: false,
            history_unavailable: false,
            last_finalized_turn_id: None,
        }
    }

    /// Whether the subagent is currently running (not finished).
    pub fn is_running(&self) -> bool {
        !self.finished
    }

    /// Elapsed time since spawn.
    pub fn elapsed(&self) -> std::time::Duration {
        self.started_at.elapsed()
    }

    /// Display-ready elapsed duration.
    pub fn display_elapsed(&self) -> std::time::Duration {
        if self.finished {
            self.duration_ms
                .map(std::time::Duration::from_millis)
                .unwrap_or_else(|| self.elapsed())
        } else {
            self.elapsed()
        }
    }

    pub fn display_elapsed_at(&self, now: Instant) -> std::time::Duration {
        if self.finished {
            self.duration_ms
                .map(std::time::Duration::from_millis)
                .unwrap_or_else(|| now.saturating_duration_since(self.started_at))
        } else {
            now.saturating_duration_since(self.started_at)
        }
    }
}

fn effective_grow_home() -> std::path::PathBuf {
    config::grow_home()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildReplayOutcome {
    Empty,
    Emitted,
}

/// Best-effort replay of a child's conversation from the Solaris session volume.
pub(crate) fn replay_inherited_updates(
    child_view: &mut crate::app::agent_view::AgentView,
    root_session_id: Option<&str>,
    child_session_id: &str,
) -> Option<ChildReplayOutcome> {
    let home = effective_grow_home();
    let volume_sid = root_session_id.unwrap_or(child_session_id);
    let snap_res = TranscriptSnapshot::capture_in(&home, volume_sid)
        .or_else(|_| TranscriptSnapshot::capture_in(&home, child_session_id));

    let mut snap = match snap_res {
        Ok(s) => s,
        Err(_) => return Some(ChildReplayOutcome::Empty),
    };

    let Ok(session) = snap.read_session(child_session_id) else {
        return Some(ChildReplayOutcome::Empty);
    };

    let emitted = !session.events.is_empty();
    if emitted {
        let mut projection = TranscriptProjection::default();
        projection
            .scrollback
            .set_appearance(child_view.scrollback.appearance().clone());
        for event in session.events {
            projection.apply(event);
        }
        projection.finish_snapshot();
        child_view.scrollback = projection.scrollback;
    }

    let error_id = format!("child-history-error:{child_session_id}");
    let error_entry = child_view
        .scrollback
        .iter_entries()
        .find_map(|(id, entry)| {
            (entry.block.immutable_event_id() == Some(error_id.as_str())).then_some(id)
        });
    if let Some(id) = error_entry {
        child_view.scrollback.remove_entry(id);
    }
    if emitted {
        crate::memory_release::release_retained_memory_with("subagent-replay");
        Some(ChildReplayOutcome::Emitted)
    } else {
        Some(ChildReplayOutcome::Empty)
    }
}

/// True when the child scrollback has no substantive replay content yet.
fn subagent_child_needs_replay(child_view: &crate::app::agent_view::AgentView) -> bool {
    let len = child_view.scrollback.len();
    if len == 0 {
        return true;
    }
    for i in 0..len {
        let Some(entry) = child_view.scrollback.entry(i) else {
            continue;
        };
        match &entry.block {
            crate::scrollback::block::RenderBlock::UserPrompt(_)
            | crate::scrollback::block::RenderBlock::Notice(_) => {}
            crate::scrollback::block::RenderBlock::ToolCall(
                crate::scrollback::blocks::ToolCallBlock::Other(block),
            ) if block.immutable_event_id().is_some_and(|id| {
                id.starts_with("parent-message:") && block.communication_body().is_some()
            }) => {}
            _ => return false,
        }
    }
    true
}

/// Replay child conversation when opening fullscreen if spawn-time replay
/// has not run yet and scrollback only has the injected task prompt (or is empty).
pub(crate) fn ensure_subagent_child_replayed(
    parent: &mut crate::app::agent_view::AgentView,
    child_sid: &str,
) -> bool {
    if parent
        .subagent_views
        .get(child_sid)
        .is_some_and(|child| child.child_seed_history.is_some())
    {
        return true;
    }
    let should_replay = parent
        .session
        .subagent_sessions
        .get(child_sid)
        .is_some_and(|info| !info.child_updates_replayed)
        && parent
            .subagent_views
            .get(child_sid)
            .is_some_and(|v| subagent_child_needs_replay(v.as_ref()));
    if !should_replay {
        return true;
    }
    let finished_state = parent
        .session
        .subagent_sessions
        .get(child_sid)
        .filter(|info| info.finished)
        .map(|info| {
            (
                info.duration_ms.map(std::time::Duration::from_millis),
                info.status.as_deref().map(str::to_owned),
            )
        });
    let (parent_label, parent_id) =
        resolve_child_parent_delivery(&parent.session.subagent_sessions, child_sid);
    let parent_turn_running =
        parent.session.state.is_turn_running() || parent.session.state.is_cancelling();
    let root_sid = parent.session.session_id.as_ref().map(|s| s.0.to_string());
    if let Some(child_view) = parent.subagent_views.get_mut(child_sid) {
        let Some(emission) =
            replay_inherited_updates(child_view, root_sid.as_deref(), child_sid)
        else {
            return false;
        };
        if finished_state.is_some()
            && emission == ChildReplayOutcome::Empty
            && subagent_child_needs_replay(child_view)
        {
            let mut notice = crate::scrollback::blocks::NoticeBlock::new(
                "Child history is unavailable. Reopen the child to retry.",
            );
            notice.event_id = Some(format!("child-history-error:{child_sid}"));
            child_view
                .scrollback
                .push_block_if_absent(crate::scrollback::block::RenderBlock::Notice(notice));
            return false;
        }
        if let Some((elapsed, status)) = finished_state {
            if matches!(status.as_deref(), Some("cancelled" | "terminated")) {
                finalize_cancelled_child_view(child_view, elapsed.unwrap_or_default());
            } else if status.as_deref() != Some("failed") {
                finalize_finished_child_view(
                    child_view,
                    elapsed,
                    None,
                    &parent_label,
                    Some(&parent_id),
                );
            } else {
                child_view.scrollback.finish_all_running();
            }
        } else if !parent_turn_running {
            child_view.scrollback.finish_all_running();
        }
    }
    if let Some(info) = parent.session.subagent_sessions.get_mut(child_sid) {
        info.child_updates_replayed = true;
    }
    if parent
        .subagent_views
        .get(child_sid)
        .is_some_and(|child| child.session.models.current.is_some())
    {
        crate::app::runtime_handler::sync_child_control_projection(parent, child_sid);
    }
    true
}

/// Resolve the `(display_label, parent_id)` pair describing which parent
/// conversation receives a child conversation's completed phase report.
pub(crate) fn resolve_child_parent_delivery(
    subagents: &std::collections::HashMap<String, SubagentInfo>,
    child_id: &str,
) -> (String, String) {
    let parent_id = subagents
        .get(child_id)
        .and_then(|info| info.parent_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main");
    let label = lookup_conversation_target_label(subagents, parent_id)
        .map(|l| clamp_conversation_target_header(&l))
        .unwrap_or_else(|| parent_id.to_owned());
    (label, parent_id.to_owned())
}

/// Finalize a finished child phase: return child turn state to `Idle` and append
/// one deduplicated parent-delivery `TurnCompleted` footer.
pub(crate) fn finalize_finished_child_view(
    child_view: &mut crate::app::agent_view::AgentView,
    elapsed: Option<std::time::Duration>,
    turn_id: Option<&str>,
    delivered_to: &str,
    delivered_to_id: Option<&str>,
) {
    crate::app::runtime_handler::settle_unfinished_image_recovery(
        &mut child_view.scrollback,
        child_view.session.current_prompt_id.as_deref(),
        "Image recovery interrupted",
    );
    child_view
        .session
        .finish_turn(&mut child_view.scrollback);
    child_view.mark_turn_finished();
    child_view.scrollback.finish_all_running();
    let event_id = match (child_view.session.session_id.as_ref(), turn_id) {
        (Some(sid), Some(tid)) if !tid.is_empty() => {
            Some(format!("subagent-turn:{}:{tid}", sid.0))
        }
        (Some(sid), _) => Some(format!("subagent-finished:{}", sid.0)),
        (None, Some(tid)) if !tid.is_empty() => Some(format!("subagent-turn:{tid}")),
        (None, _) => None,
    };
    if turn_id.is_none()
        && child_view.scrollback.len() > 0
        && child_view
            .scrollback
            .entry(child_view.scrollback.len() - 1)
            .is_some_and(|entry| {
                matches!(
                    &entry.block,
                    crate::scrollback::block::RenderBlock::SessionEvent(ev)
                        if matches!(
                            ev.event,
                            crate::scrollback::blocks::SessionEvent::TurnCompleted { .. }
                        )
                )
            })
    {
        return;
    }
    child_view.scrollback.push_block_if_absent(
        crate::scrollback::block::RenderBlock::child_turn_completed(
            elapsed,
            delivered_to.to_owned(),
            delivered_to_id.map(str::to_owned),
            event_id,
        ),
    );
}

/// Finalize a cancelled/killed child view cleanly with a `TurnCancelled` marker.
pub(crate) fn finalize_cancelled_child_view(
    child_view: &mut crate::app::agent_view::AgentView,
    elapsed: std::time::Duration,
) {
    crate::app::runtime_handler::settle_unfinished_image_recovery(
        &mut child_view.scrollback,
        child_view.session.current_prompt_id.as_deref(),
        "Image recovery cancelled",
    );
    child_view
        .session
        .finish_turn(&mut child_view.scrollback);
    child_view.mark_turn_finished();
    child_view.scrollback.finish_all_running();
    let event_id = child_view
        .session
        .session_id
        .as_ref()
        .map(|sid| format!("subagent-cancelled:{}", sid.0));
    child_view.scrollback.push_block_if_absent(
        crate::scrollback::block::RenderBlock::session_event_with_id(
            crate::scrollback::blocks::SessionEvent::TurnCancelled { elapsed },
            event_id,
        ),
    );
}

fn join_meta_parts(parts: &[Option<&str>]) -> String {
    let non_empty: Vec<&str> = parts.iter().copied().flatten().collect();
    if non_empty.is_empty() {
        String::new()
    } else {
        non_empty.join(" \u{00b7} ")
    }
}

pub(crate) fn format_type_label(subagent_type: &str) -> &str {
    match subagent_type {
        "general-purpose" => "general",
        other => other,
    }
}

pub(crate) fn format_context_badge(info: &SubagentInfo) -> &str {
    match info.context_source.as_deref() {
        Some("resumed") => "resumed",
        Some("forked") => "forked",
        _ => "",
    }
}

fn parse_tag_prefix(description: &str) -> (Option<&str>, &str) {
    if let Some(rest) = description.strip_prefix('[')
        && let Some(close) = rest.find(']')
    {
        let tag = rest[..close].trim();
        if !tag.is_empty() {
            return (Some(tag), rest[close + 1..].trim_start());
        }
    }
    (None, description)
}

pub(crate) fn format_subagent_label(info: &SubagentInfo) -> (String, String) {
    let (tag, clean_desc) = parse_tag_prefix(&info.description);
    let raw_label = if info.subagent_type.as_ref() != "general-purpose" {
        format_type_label(&info.subagent_type).to_string()
    } else if let Some(tag) = tag {
        tag.to_string()
    } else {
        "general".to_string()
    };
    let mut chars = raw_label.chars();
    let label = match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => raw_label,
    };
    (label, clean_desc.to_string())
}

pub(crate) fn format_subagent_title(info: &SubagentInfo) -> String {
    let (label, description) = format_subagent_label(info);
    if description.is_empty() {
        label
    } else {
        format!("{label} {description}")
    }
}

/// Maximum characters for a conversation target label rendered in scrollback headers
/// (`Send to conversation → …`, `Ask conversation → …`, `Cancel conversation → …`,
/// `Terminate conversation → …`, `Configure conversation → …`, `Delegate to conversation → …`,
/// `Worktree … → …`, `Consulted by …`).
const MAX_CONVERSATION_TARGET_HEADER_CHARS: usize = 72;

pub(crate) fn clamp_conversation_target_header(s: &str) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_else(|| s.trim());
    if line.chars().count() <= MAX_CONVERSATION_TARGET_HEADER_CHARS {
        line.to_owned()
    } else {
        let prefix: String = line
            .chars()
            .take(MAX_CONVERSATION_TARGET_HEADER_CHARS.saturating_sub(1))
            .collect();
        format!("{prefix}…")
    }
}

/// Resolve the user-facing display target for cross-conversation actions.
///
/// Prefers the conversation's semantic title (`info.description`, with any
/// `[tag]` prefix stripped) so sibling conversations sharing the same agent
/// role (e.g., two `software-engineering/software-architect` children) are
/// immediately distinguishable. Falls back to `<short-role> (<6-char id>)`
/// only when no title is available yet.
pub(crate) fn format_conversation_target_label(info: &SubagentInfo, target_id: &str) -> String {
    let (label, desc) = format_subagent_label(info);
    let desc = desc.trim();
    if !desc.is_empty() && desc != target_id {
        return desc.to_owned();
    }
    if !label.is_empty()
        && !label.eq_ignore_ascii_case("conversation")
        && !label.eq_ignore_ascii_case("subagent")
    {
        let short_role = label.rsplit('/').next().unwrap_or(&label).trim();
        let short_id: String = target_id
            .strip_prefix("conv_")
            .unwrap_or(target_id)
            .chars()
            .take(6)
            .collect();
        if !short_id.is_empty() && target_id != "main" {
            return format!("{short_role} ({short_id})");
        }
        return short_role.to_owned();
    }
    target_id.to_owned()
}

/// Lookup a conversation target label in `subagents` (mapping `"main"` → `"main"`).
pub(crate) fn lookup_conversation_target_label(
    subagents: &std::collections::HashMap<String, SubagentInfo>,
    target_id: &str,
) -> Option<String> {
    if target_id == "main" {
        return Some("main".to_owned());
    }
    let info = subagents
        .get(target_id)
        .or_else(|| subagents.values().find(|s| s.subagent_id.as_ref() == target_id))?;
    Some(format_conversation_target_label(info, target_id))
}

/// Refresh cross-conversation target labels in an existing `ScrollbackState`.
///
/// When `only_cid` is `Some(cid)`, only rows targeting `cid` are updated (used on
/// live `SubagentUpdated` after sideband summarization); when `None`, all rows with
/// a `target_conversation_id` are refreshed (used after historical page hydration).
pub(crate) fn refresh_conversation_target_labels_in_scrollback(
    scrollback: &mut crate::scrollback::state::ScrollbackState,
    subagents: &std::collections::HashMap<String, SubagentInfo>,
    only_cid: Option<&str>,
) {
    use crate::scrollback::block::RenderBlock;
    use crate::scrollback::blocks::tool::ToolCallBlock;

    let mut dirty_tool_ids = Vec::new();
    let mut dirty_event_ids = Vec::new();
    for (entry_id, entry) in scrollback.iter_entries() {
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Other(other)) => {
                let Some(ref target_cid) = other.target_conversation_id else {
                    continue;
                };
                if let Some(filter) = only_cid
                    && target_cid != filter
                {
                    continue;
                }
                let Some(resolved) = lookup_conversation_target_label(subagents, target_cid) else {
                    continue;
                };
                let clamped = clamp_conversation_target_header(&resolved);
                dirty_tool_ids.push((entry_id, clamped));
            }
            RenderBlock::SessionEvent(block) => {
                let Some(ref target_cid) = block.delivered_to_id else {
                    continue;
                };
                if let Some(filter) = only_cid
                    && target_cid != filter
                {
                    continue;
                }
                let Some(resolved) = lookup_conversation_target_label(subagents, target_cid) else {
                    continue;
                };
                let clamped = clamp_conversation_target_header(&resolved);
                dirty_event_ids.push((entry_id, clamped));
            }
            _ => {}
        }
    }
    for (entry_id, new_label) in dirty_tool_ids {
        let mut changed = false;
        if let Some(entry) = scrollback.get_by_id_mut(entry_id)
            && let RenderBlock::ToolCall(ToolCallBlock::Other(other)) = &mut entry.block
            && other.retarget_conversation_label(&new_label)
        {
            entry.invalidate_cache();
            changed = true;
        }
        if changed {
            scrollback.mark_height_dirty(entry_id);
        }
    }
    for (entry_id, new_label) in dirty_event_ids {
        let mut changed = false;
        if let Some(entry) = scrollback.get_by_id_mut(entry_id)
            && let RenderBlock::SessionEvent(block) = &mut entry.block
            && block.retarget_delivered_to_label(&new_label)
        {
            entry.invalidate_cache();
            changed = true;
        }
        if changed {
            scrollback.mark_height_dirty(entry_id);
        }
    }
}

pub(crate) fn format_subagent_meta(model: Option<&str>) -> String {
    let bare = join_meta_parts(&[model]);
    if bare.is_empty() {
        bare
    } else {
        format!(" ({bare})")
    }
}

/// Compact model label shared by the Tasks row and opened child title.
pub(crate) fn format_subagent_model(
    model: Option<&str>,
    effort: Option<ReasoningEffort>,
) -> String {
    let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) else {
        return String::new();
    };
    match effort {
        Some(effort) => format!("{model} ({effort})"),
        None => model.to_owned(),
    }
}

/// Format a [`TurnActivity`] into a concise display label.
pub(crate) fn format_activity_label(activity: &crate::stream::tracker::TurnActivity) -> String {
    use crate::stream::tracker::TurnActivity;
    match activity {
        TurnActivity::Thinking => "Thinking".to_string(),
        TurnActivity::Responding => "Responding".to_string(),
        TurnActivity::ToolRunning { title, description } => {
            if let Some(desc) = description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                crate::stream::tracker::format_waiting_for_subject(desc)
            } else if title.is_empty() {
                "Running tool".to_string()
            } else {
                let first_line = title.lines().next().unwrap_or(title);
                let max_len = crate::stream::tracker::MAX_ACTIVITY_SUBJECT_CHARS;
                if first_line.len() <= max_len {
                    format!("Running: {first_line}")
                } else {
                    let char_count = first_line.chars().count();
                    if char_count <= max_len {
                        format!("Running: {first_line}")
                    } else {
                        let truncated: String = first_line.chars().take(max_len).collect();
                        format!("Running: {truncated}\u{2026}")
                    }
                }
            }
        }
        TurnActivity::AutoCompacting => "Compacting".to_string(),
        TurnActivity::Retrying {
            attempt,
            max_retries,
            ..
        } => {
            format!("Retrying ({attempt}/{max_retries})")
        }
        TurnActivity::Waiting(reason) => reason.label(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::meta::NotificationMeta;
    use crate::stream::model_state::ModelState;
    use crate::stream::tracker::{TurnActivity, WaitingReason};
    use crate::app::agent_view::AgentView;
    use crate::app::session::{AgentId, AgentSession};
    use crate::event_model;
    use crate::scrollback::block::RenderBlock;
    use crate::scrollback::blocks::communication::{CommunicationBody, CommunicationSectionKind};
    use crate::scrollback::blocks::{OtherToolCallBlock, ToolCallBlock};
    use crate::scrollback::state::ScrollbackState;
    use grow_runtime::types::ModelId;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Instant;

    fn make_info() -> SubagentInfo {
        SubagentInfo {
            subagent_id: "sa-1".into(),
            child_session_id: "cs-1".into(),
            parent_id: None,
            description: "test task".into(),
            subagent_type: "explore".into(),
            model: None,
            reasoning_effort: None,
            context_source: None,
            resumed_from: None,
            capability_mode: None,
            permission_mode: None,
            effective_permission_mode: None,
            context_normalized: false,
            parent_prompt_id: None,
            started_at: Instant::now(),
            last_progress_at: Instant::now(),
            finished: false,
            status: None,
            error: None,
            duration_ms: None,
            tool_calls: None,
            turns: None,
            turn_count: None,
            tool_call_count: None,
            tokens_used: None,
            context_window_tokens: None,
            context_usage_pct: None,
            tools_used: Vec::new(),
            error_count: None,
            activity_label: None,
            active_headline: None,
            task_board_counts: crate::views::todo_pane::TodoCounts::default(),
            task_board_rev: None,
            is_background: false,
            pending_kill: false,
            kill_requested_at: None,
            scrollback_entry_id: None,
            prompt: None,
            child_cwd: None,
            worktree_path: None,
            child_updates_replayed: false,
            history_unavailable: false,
            last_finalized_turn_id: None,
        }
    }

    fn make_min_child_view() -> AgentView {
        let session = AgentSession::new(
            AgentId(0),
            Some(event_model::SessionId::new(Arc::from("child"))),
            ModelState::default(),
            PathBuf::from("/tmp"),
            grow_runtime::PermissionMode::Ask,
        );
        AgentView::new(session, ScrollbackState::new())
    }

    fn seed_tool_call(view: &mut AgentView) {
        view.session.tracker.handle_update(
            event_model::SessionUpdate::ToolCall(
                event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("tc1")), "Read foo")
                    .kind(event_model::ToolKind::Other)
                    .status(event_model::ToolCallStatus::Pending)
                    .content(vec![])
                    .locations(vec![]),
            ),
            &NotificationMeta::default(),
            &mut view.scrollback,
        );
    }

    #[test]
    fn subagent_child_needs_replay_empty_scrollback() {
        let view = make_min_child_view();
        assert!(subagent_child_needs_replay(&view));
    }

    #[test]
    fn subagent_child_needs_replay_prompt_only() {
        let mut view = make_min_child_view();
        view.scrollback
            .push_block(RenderBlock::user_prompt("scan src/"));
        assert!(subagent_child_needs_replay(&view));
    }

    #[test]
    fn subagent_child_needs_replay_false_when_tool_call_present() {
        let mut view = make_min_child_view();
        seed_tool_call(&mut view);
        assert!(!subagent_child_needs_replay(&view));
    }

    #[test]
    fn subagent_child_needs_replay_rejects_outgoing_communication_rows() {
        let mut view = make_min_child_view();
        let body = CommunicationBody::new()
            .with_section(CommunicationSectionKind::Message, "outgoing guidance");
        let row = OtherToolCallBlock::new("send_subagent_message → child", "Received")
            .with_communication_body(body);
        view.scrollback
            .push_block(RenderBlock::ToolCall(ToolCallBlock::Other(row)));
        assert!(!subagent_child_needs_replay(&view));
    }

    #[test]
    fn ensure_subagent_child_replayed_skips_when_spawn_flag_set() {
        let mut parent = make_min_child_view();
        let child_sid = "child-skip";
        let mut child = make_min_child_view();
        child
            .scrollback
            .push_block(RenderBlock::user_prompt("task only"));
        parent
            .subagent_views
            .insert(child_sid.to_string(), Box::new(child));
        let mut info = make_info();
        info.child_session_id = child_sid.into();
        info.child_updates_replayed = true;
        parent
            .session
            .subagent_sessions
            .insert(child_sid.to_string(), info);
        ensure_subagent_child_replayed(&mut parent, child_sid);
        let child = parent.subagent_views.get(child_sid).unwrap();
        assert_eq!(child.scrollback.len(), 1);
        assert!(matches!(
            child.scrollback.entry(0).unwrap().block,
            RenderBlock::UserPrompt(_)
        ));
    }

    #[test]
    fn ensure_subagent_child_replayed_syncs_current_effort_to_parent() {
        let mut parent = make_min_child_view();
        let child_sid = "child-effort-replay";
        let mut child = make_min_child_view();
        child
            .session
            .models
            .set_current(ModelId::new("grow-3"), Some(ReasoningEffort::High));
        parent
            .subagent_views
            .insert(child_sid.to_string(), Box::new(child));
        let mut info = make_info();
        info.child_session_id = child_sid.into();
        info.model = Some(Arc::from("grow-3"));
        info.reasoning_effort = Some(ReasoningEffort::Max);
        parent
            .session
            .subagent_sessions
            .insert(child_sid.to_string(), info);

        ensure_subagent_child_replayed(&mut parent, child_sid);

        let info = &parent.session.subagent_sessions[child_sid];
        assert!(info.child_updates_replayed);
        assert_eq!(info.reasoning_effort, Some(ReasoningEffort::High));
    }

    #[test]
    fn subagent_meta_and_model_labels() {
        assert_eq!(format_subagent_meta(None), "");
        assert_eq!(format_subagent_meta(Some("grow-3")), " (grow-3)");
        assert_eq!(
            format_subagent_model(Some("bigmodel/glm-5.3"), Some(ReasoningEffort::Max)),
            "bigmodel/glm-5.3 (max)"
        );
        assert_eq!(format_subagent_model(Some("grow-3"), None), "grow-3");
        assert_eq!(format_subagent_model(None, Some(ReasoningEffort::Max)), "");
    }

    #[test]
    fn subagent_label_and_badges() {
        assert_eq!(format_type_label("general-purpose"), "general");
        assert_eq!(format_type_label("explore"), "explore");

        let mut info = make_info();
        info.context_source = Some("resumed".into());
        assert_eq!(format_context_badge(&info), "resumed");
        info.context_source = Some("forked".into());
        assert_eq!(format_context_badge(&info), "forked");
        info.context_source = Some("new".into());
        assert_eq!(format_context_badge(&info), "");

        info.subagent_type = "explore".into();
        info.description = "[deep-dive] find auth code".into();
        let (label, desc) = format_subagent_label(&info);
        assert_eq!(label, "Explore");
        assert_eq!(desc, "find auth code");

        info.subagent_type = "general-purpose".into();
        info.description = "[security-fix] patch XSS".into();
        let (label, desc) = format_subagent_label(&info);
        assert_eq!(label, "Security-fix");
        assert_eq!(desc, "patch XSS");
    }

    #[test]
    fn activity_labels_format_cleanly() {
        assert_eq!(format_activity_label(&TurnActivity::Thinking), "Thinking");
        assert_eq!(
            format_activity_label(&TurnActivity::Responding),
            "Responding"
        );
        assert_eq!(
            format_activity_label(&TurnActivity::AutoCompacting),
            "Compacting"
        );
        assert_eq!(
            format_activity_label(&TurnActivity::Waiting(
                WaitingReason::conversation_observe()
            )),
            WaitingReason::conversation_observe().label()
        );
    }
}
