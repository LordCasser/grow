//! StreamUpdateTracker — converts ACP SessionUpdate events into scrollback mutations.
//!
//! This is a stateful streaming machine: it tracks which entries are currently
//! being streamed to (agent message, thinking) and which tool calls are pending.
//! Each `handle_update()` call processes one event and mutates the scrollback.
use crate::stream::meta::{NotificationMeta, user_message_chunk_meta, user_prompt_meta};
use crate::scrollback::block::RenderBlock;
use crate::scrollback::blocks::communication::{CommunicationBody, CommunicationSectionKind};
use crate::scrollback::blocks::tool::list_dir::ListDirToolCallBlock;
use crate::scrollback::blocks::tool::search::{
    SearchFileMatch, SearchInputMeta, SearchLineMatch, SearchOutputMode, SearchToolCallBlock,
};
use crate::scrollback::blocks::tool::{
    EditHighlightPhase, EditToolCallBlock, ExecuteToolCallBlock, IntegrationSearchToolCallBlock,
    LineRange, OtherToolCallBlock, ReadMediaKind, ReadToolCallBlock, SkillDisplayStatus,
    ToolCallBlock, UseToolCallBlock, WebFetchToolCallBlock,
};
use crate::scrollback::entry::{EntryId, ScrollbackEntry};
use crate::scrollback::state::ScrollbackState;
use crate::scrollback::state::verb_group::verb_group_kind_changed;
use crate::event_model;
use chrono::{DateTime, Local, TimeZone};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tools::types::output::{BashOutput, ToolOutput};
use tools::types::output::{ReadFileOutput, WebFetchOutput};
use tools::util::strip_redundant_session_cd;
use tracing::debug;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SamplingAttemptState {
    Started,
    Accepted,
    Discarded,
}
/// Convert a UTC millisecond timestamp to local time.
fn utc_ms_to_local(ms: i64) -> DateTime<Local> {
    chrono::Utc
        .timestamp_millis_opt(ms)
        .single()
        .map(|utc| utc.with_timezone(&Local))
        .unwrap_or_else(Local::now)
}
/// What the agent is currently doing within a turn.
///
/// Derived from the tracker's internal state by [`StreamUpdateTracker::activity()`].
/// Used by the turn status line widget to show context-appropriate indicators.
///
/// Note: `Idle` here means "the tracker has no in-flight work". The caller
/// should check `TurnState` to distinguish true idle (no turn) from waiting
/// (turn started, but no chunks received yet).
/// Why a turn is open but nothing is streaming right now.
///
/// Replaces the old single, opaque "Waiting…" placeholder: instead of treating
/// the absence of activity as one undifferentiated state, the turn-status line
/// names *what* the agent is blocked on. Resolved partly by the tracker (the
/// blocking tool waits it suppresses — see [`StreamUpdateTracker::activity`]) and
/// partly at the view boundary (`Model`/`Subagent`, which need turn-state and
/// the subagent registry the tracker doesn't own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitingReason {
    /// Waiting for the model to (re)start streaming — the first token after the
    /// prompt is sent, or the gap after a tool completes before the next
    /// inference step begins.
    Model,
    /// The previous step has closed and the Shell is rebuilding the selected
    /// Agent harness before it admits the next model request.
    AgentSwitch,
    /// Blocked waiting on child conversations via Solaris `conversation_observe`.
    ///
    /// `conversation_ids` come from `raw_input.conversationIds`. `subject` is an
    /// optional human-readable display label resolved by the view from live
    /// conversation metadata. Only `waits == true` (`wait: true`) blocks the turn.
    ConversationObserve {
        conversation_ids: Vec<String>,
        subject: Option<String>,
        waits: bool,
    },
    /// Blocked waiting for background terminal output (`get_command_output`).
    ///
    /// `task_ids` come from the tool's `raw_input` (empty until it arrives).
    /// `subject` is an optional display name (description preferred, else
    /// command) filled in by the view from live task state — the tracker
    /// itself always leaves it `None`.
    TaskOutput {
        task_ids: Vec<String>,
        subject: Option<String>,
        /// True when the call blocks (`timeout_ms > 0` in raw_input); an
        /// instant poll (0/missing) can't be shortened by interjecting.
        /// Defaults to false until raw_input arrives.
        waits: bool,
    },
    /// Explicit sleep / await (`Await` / `Sleep …`).
    Sleep,
    /// The work completed but the shell is still committing its terminal result.
    Settling,
    /// A status query could not confirm the target's current state.
    ObservationUnknown,
    /// A terminal result exists, but this view cannot safely finalize without
    /// the exact prompt identity or delivery confirmation.
    DeliveryPending,
}
/// Max chars for wait/tool *description* subjects in status UI (matches
/// tool-title truncation in `format_activity_label`).
pub const MAX_ACTIVITY_SUBJECT_CHARS: usize = 40;
/// First non-empty trimmed line, clamped to [`MAX_ACTIVITY_SUBJECT_CHARS`].
pub fn clamp_activity_subject(s: &str) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_else(|| s.trim());
    if line.chars().count() <= MAX_ACTIVITY_SUBJECT_CHARS {
        line.to_string()
    } else {
        line.chars().take(MAX_ACTIVITY_SUBJECT_CHARS).collect()
    }
}
/// Shared in-progress subject label (clamped description/command) used by
/// turn-status, title bar, and dashboard/conversation activity columns.
///
/// Renders as `{subject}…` — no "Waiting for" prefix or quotes — so a
/// description like `Wait 5 seconds` reads cleanly next to the spinner.
pub fn format_waiting_for_subject(subject: &str) -> String {
    let clamped = clamp_activity_subject(subject);
    if clamped.is_empty() {
        "Waiting on task output…".to_string()
    } else {
        format!("{clamped}…")
    }
}
impl WaitingReason {
    /// Unit constructor for a blocking `conversation_observe` wait with no
    /// resolved target labels yet.
    pub fn conversation_observe() -> Self {
        Self::ConversationObserve {
            conversation_ids: Vec::new(),
            subject: None,
            waits: true,
        }
    }
    /// Unit constructor for a task-output wait with no known ids/subject yet.
    /// A known-blocking task-output wait (the only kind `activity()` shows).
    pub fn task_output() -> Self {
        Self::TaskOutput {
            task_ids: Vec::new(),
            subject: None,
            waits: true,
        }
    }
    /// User-facing spinner label.
    pub fn label(&self) -> String {
        match self {
            Self::Model => "Waiting for response…".to_string(),
            Self::AgentSwitch => "Switching Agent…".to_string(),
            Self::ConversationObserve {
                subject: Some(subject),
                ..
            } => {
                let clamped = clamp_activity_subject(subject);
                if clamped.is_empty() {
                    "Waiting on conversations…".to_string()
                } else {
                    format!("Waiting on {clamped}…")
                }
            }
            Self::ConversationObserve { .. } => "Waiting on conversations…".to_string(),
            Self::TaskOutput {
                subject: Some(subject),
                ..
            } => format_waiting_for_subject(subject),
            Self::TaskOutput { .. } => "Waiting on task output…".to_string(),
            Self::Sleep => "Sleeping…".to_string(),
            Self::Settling => "Finalizing result…".to_string(),
            Self::ObservationUnknown => "Status unconfirmed…".to_string(),
            Self::DeliveryPending => "Result committed; delivery pending…".to_string(),
        }
    }
    /// Short, stable snake_case label for diagnostics / phase-transition logs.
    pub fn as_diagnostics_label(&self) -> &'static str {
        match self {
            Self::Model => "waiting_model",
            Self::AgentSwitch => "switching_agent",
            Self::ConversationObserve { .. } => "waiting_conversation_observe",
            Self::TaskOutput { .. } => "waiting_task_output",
            Self::Sleep => "waiting_sleep",
            Self::Settling => "finalizing_result",
            Self::ObservationUnknown => "status_unconfirmed",
            Self::DeliveryPending => "delivery_pending",
        }
    }
}
/// A suppressed blocking tool's wait, tagged with the stream it was registered
/// under (drives `drop_stale_blocking_waits`).
#[derive(Debug, Clone)]
struct BlockingWait {
    reason: WaitingReason,
    stream_start_ms: Option<i64>,
}
/// `strings`-greppable marker proving a binary carries this fix (kept by `#[used]`).
#[used]
static PAGER_IMPL_WAIT_STATUS_MIDTURN: &str = "PAGER_IMPL_wait_status_midturn";
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnActivity {
    /// Agent is streaming thinking/chain-of-thought content.
    Thinking,
    /// Agent is streaming response text.
    Responding,
    /// A tool is executing.
    ToolRunning {
        /// Tool title (e.g., command name, file path). Used for `Run …`
        /// when no human description is available.
        title: String,
        /// Optional human description from tool input (e.g. bash
        /// `description`). Prefer this over `Run <command>` when set
        /// (renders as `{desc}…`).
        description: Option<String>,
    },
    /// Auto-compaction in progress (mid-turn, agent-initiated).
    AutoCompacting,
    /// A retry is in progress (transient error, empty response, etc.).
    Retrying {
        /// Current retry attempt number (1-indexed).
        attempt: u32,
        /// Maximum number of retries allowed.
        max_retries: u32,
        /// Scheduled backoff delay before the next attempt in milliseconds (`0` omits wait text).
        delay_ms: u64,
        /// Human-readable reason for the retry.
        reason: String,
    },
    /// Turn is open but nothing is streaming; `reason` says what we're waiting
    /// on. Replaces the implicit "no activity == generic Waiting…" placeholder.
    Waiting(WaitingReason),
}
impl TurnActivity {
    /// Short, stable label for diagnostics / profiling logs.
    pub fn as_label(&self) -> &'static str {
        match self {
            Self::Thinking => "thinking",
            Self::Responding => "responding",
            Self::ToolRunning { .. } => "tool_running",
            Self::AutoCompacting => "compacting",
            Self::Retrying { .. } => "retrying",
            Self::Waiting(reason) => reason.as_diagnostics_label(),
        }
    }
}
/// Format a retry backoff wait in compact human form (`"750ms"`, `"8s"`, `"1m"`, `"1m5s"`).
/// Returns `None` when `delay_ms == 0`.
pub fn format_retry_delay_short(delay_ms: u64) -> Option<String> {
    if delay_ms == 0 {
        return None;
    }
    if delay_ms < 1_000 {
        return Some(format!("{delay_ms}ms"));
    }
    let secs = delay_ms.saturating_add(500) / 1_000;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            Some(format!("{mins}m"))
        } else {
            Some(format!("{mins}m{rem}s"))
        }
    }
}

/// Shared compact retry activity formatter used by both turn status and child activity labels.
pub fn format_retry_activity_core(
    attempt: u32,
    max_retries: u32,
    delay_ms: u64,
    reason: &str,
) -> String {
    let progress = if max_retries > 0 {
        format!("{attempt}/{max_retries}")
    } else {
        format!("attempt {attempt}")
    };
    let timing = match format_retry_delay_short(delay_ms) {
        Some(delay) => format!("{progress} in {delay}"),
        None => progress,
    };
    let reason = reason.trim();
    if reason.is_empty() {
        format!("Retrying ({timing})")
    } else {
        format!("Retrying ({timing} · {reason})")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedSamplingAttempt {
    Previewing,
    Accepted,
    Discarded,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SamplingAttemptKey {
    request_id: String,
    attempt: u32,
}
/// Tracks in-flight streaming state for one agent's turn.
///
/// Converts ACP `SessionUpdate` variants into scrollback entry mutations.
/// Does nothing else — no UI, no networking, just data transformation.
#[derive(Debug, Default)]
pub struct StreamUpdateTracker {
    /// Offline transcript projection includes historical thinking even when
    /// the current live UI preference hides it.
    historical_thinking: bool,
    /// Entry currently receiving AgentMessageChunk deltas.
    /// None between turns or before first message chunk.
    current_agent_msg: Option<EntryId>,
    /// Entry currently receiving AgentThoughtChunk deltas.
    /// None when agent isn't thinking.
    current_thinking: Option<EntryId>,
    /// Tool calls in flight, keyed by ACP tool call ID string.
    /// Stores the base ToolCall for field merging with ToolCallUpdate.
    pending_tools: HashMap<String, PendingTool>,
    /// Display ownership survives tool completion and turn boundaries so a
    /// Timeline Hook snapshot can find the original (possibly merged) row.
    /// A known hidden tool maps to None, distinct from a not-yet-seen ToolCall.
    tool_entries: HashMap<String, Option<EntryId>>,
    /// Direct Hook notifications can overtake buffered ACP ToolCall events.
    pending_tool_hooks: HashMap<String, crate::scrollback::blocks::tool::ToolCallHookData>,
    /// One expandable row for historical hooks without a visible tool owner.
    hook_history_entry: Option<EntryId>,
    /// Hook Timeline occurrences already projected into this view. Live and
    /// reconnect snapshots share the immutable occurrence id, so a renderer
    /// never attaches or announces the same completed occurrence twice.
    seen_hook_occurrences: std::collections::HashSet<String>,
    /// ToolCallUpdates that arrived before their ToolCall (race condition).
    /// When the ToolCall arrives, we merge and create the entry immediately
    /// as completed.
    orphan_updates: HashMap<String, event_model::ToolCallUpdate>,
    /// Last computed thinking elapsed (ms) from server timestamps.
    /// Updated on every thought chunk as `agentTimestampMs - streamStartMs`.
    /// Frozen when thinking ends (passed to `finish_running_with_time`).
    last_thinking_elapsed_ms: Option<i64>,
    /// Tool call IDs suppressed from scrollback (e.g. TodoWrite).
    /// Their ToolCallUpdate counterparts are silently dropped too.
    suppressed_tools: std::collections::HashSet<String>,
    /// Suppressed-but-blocking tool calls, keyed by tool-call ID → the reason
    /// the turn is waiting. These tools (`conversation_observe`,
    /// `get_command_output`, `Sleep`, …) are kept out of `pending_tools` (so
    /// they never hit scrollback) while surfacing structured system waits in
    /// the turn status bar. Populated in `handle_tool_call`, cleared on the
    /// suppressed tool's completion update and in `finish_turn`.
    blocking_waits: std::collections::HashMap<String, BlockingWait>,
    /// Tool call IDs marked as background (`is_background=true`).
    ///
    /// First-detection (no scrollback entry yet): defers entry creation until
    /// `grow/task_backgrounded` creates a `BgTask` block.
    /// Late-detection (Execute block already exists): suppresses further output
    /// streaming; the existing block is demoted by `handle_task_backgrounded`.
    ///
    /// Value is the optional description from `raw_input.description`.
    pub(crate) bg_deferred_tools: std::collections::HashMap<String, Option<String>>,
    /// Last seen `stream_start_ms` from notification meta.
    /// When this changes, a new LLM streaming response has started — we
    /// finish any in-flight thinking/agent-message entries so the next
    /// chunks create fresh ones instead of appending to stale entries.
    last_stream_start_ms: Option<i64>,
    /// Session project cwd for display-only redundant-`cd` stripping.
    /// Set from [`AgentSession::cwd`]; not used for execution.
    session_cwd: Option<PathBuf>,
    /// Compaction-related activity override.
    /// Set by `set_compaction_activity()` from compaction events,
    /// cleared by `finish_turn()`.
    compaction_activity: Option<TurnActivity>,
    /// Retry-related activity override.
    /// Set by `set_retry_activity()` from ExtNotification `RetryState::Retrying`,
    /// auto-cleared when normal streaming data resumes (in `handle_update`)
    /// and on `finish_turn()`.
    retry_activity: Option<TurnActivity>,
    /// Pending ACP commands from the most recent `AvailableCommandsUpdate`.
    /// Consumed by the caller via `take_pending_host_commands()`. The caller
    /// is responsible for copying to `AgentSession.available_commands` and
    /// bumping `available_commands_generation`.
    pending_host_commands: Option<Vec<event_model::AvailableCommand>>,
    /// Pending agent toolset from the most recent `AvailableCommandsUpdate.meta`.
    /// Format on the wire: `{"tools": ["read_file", ...]}`.
    /// `Some(_)` only if the shell included a tools list this round.
    /// Consumed by the caller via `take_pending_runtime_tools()`.
    ///
    /// Invariant: drained synchronously by
    /// `acp_handler::handle_session_notification` immediately after each
    /// `handle_update` call -- so this field never accumulates across
    /// notifications. A meta-less follow-up update intentionally
    /// preserves the previous `Some` (see the assignment in
    /// `handle_update`) so a partial replay can't silently regress the
    /// registry to the unknown-toolset state.
    pending_runtime_tools: Option<Vec<String>>,
    /// Latest Shell-authored Behavior control projection. Unlike the command
    /// and tool drains this remains readable until a newer projection arrives.
    behavior_availability: Option<tools::types::BehaviorAvailability>,
    /// Live Edit completions awaiting full-file HL (drained via [`Self::take_pending_edit_hl`]).
    pending_edit_hl: Vec<EntryId>,
    /// Current sampler attempt used to separate preview chunks across retries.
    sampling_attempt: Option<SamplingAttemptKey>,
    /// Preview entries created from each sampler attempt. Canonical tool rows
    /// and other scrollback entries are intentionally never added here.
    sampling_preview_entries: HashMap<SamplingAttemptKey, Vec<EntryId>>,
    /// Discarded attempts reject late ACP chunks after their preview is removed.
    discarded_sampling_attempts: HashSet<SamplingAttemptKey>,
    /// Accepted attempts also reject late chunks, while retaining their preview.
    accepted_sampling_attempts: HashSet<SamplingAttemptKey>,
    /// Highest attempt observed for each logical sampler request.
    sampling_attempt_watermark: HashMap<String, u32>,
}
/// A tool call that's been started but not yet completed.
#[derive(Debug)]
struct PendingTool {
    /// Scrollback entry ID, or None if the entry hasn't been created yet.
    /// The entry is deferred until we receive the real tool kind from the
    /// first in-progress update. The initial ToolCall message often has
    /// kind=Other with no useful metadata — creating an entry from it
    /// would show a wrong block type briefly before the real kind arrives.
    entry_id: Option<EntryId>,
    base: event_model::ToolCall,
    /// Streaming UTF-8 decoder for incremental bash output deltas.
    utf8_decoder: Utf8Decoder,
    /// Stashed `started_at` from eager creation. The eagerly-created block
    /// is `ToolCallBlock::Other`; when the refinement arrives with the real
    /// kind, `transfer_timing_from` can't cross variant boundaries
    /// (Other → Search, etc.) and would silently drop the timing. This
    /// field preserves the instant so `set_started_at` can apply it to
    /// whatever variant the refined block becomes.
    started_at: Option<std::time::Instant>,
}
/// Streaming UTF-8 decoder for incremental byte deltas.
///
/// When output is split at arbitrary byte offsets, a multi-byte UTF-8
/// character can land across two deltas. Without buffering, both halves
/// would be replaced with U+FFFD by `from_utf8_lossy`, permanently
/// corrupting the character.
///
/// This decoder buffers trailing incomplete bytes from each delta and
/// prepends them to the next one. Only genuinely invalid sequences
/// (not just incomplete ones at the end) produce U+FFFD.
#[derive(Debug, Default)]
struct Utf8Decoder {
    /// Trailing bytes from the last delta that didn't form a complete
    /// UTF-8 character. At most 3 bytes (max continuation length).
    buffer: Vec<u8>,
    /// Reusable output buffer — avoids allocating a new String per delta.
    /// Cleared on each `decode()` call, grows to high-water mark and stays.
    decoded: String,
}
impl Utf8Decoder {
    /// Feed raw bytes and return the decoded string slice.
    ///
    /// Any trailing incomplete UTF-8 sequence is held back in the internal
    /// buffer and will be prepended to the next `decode()` call. Genuinely
    /// invalid byte sequences produce U+FFFD.
    ///
    /// The returned `&str` is valid until the next `decode()` call.
    fn decode(&mut self, piece: &[u8]) -> &str {
        self.decoded.clear();
        self.buffer.extend_from_slice(piece);
        let mut last_invalid_len = None;
        for chunk in self.buffer.utf8_chunks() {
            if let Some(prev) = last_invalid_len.replace(chunk.invalid().len())
                && prev > 0
            {
                self.decoded.push(char::REPLACEMENT_CHARACTER);
            }
            self.decoded.push_str(chunk.valid());
        }
        match last_invalid_len {
            Some(0) => self.buffer.clear(),
            Some(n) => {
                let keep_from = self.buffer.len() - n;
                self.buffer.drain(..keep_from);
            }
            None => self.buffer.clear(),
        }
        &self.decoded
    }
}
impl StreamUpdateTracker {
    pub fn new() -> Self {
        Self::default()
    }
    pub(crate) fn include_historical_thinking(&mut self) {
        self.historical_thinking = true;
    }
    /// Record session cwd used when stripping redundant `cd` prefixes in chrome.
    /// No-op when the path is already stored (avoids cloning on every update).
    pub fn set_session_cwd(&mut self, cwd: impl AsRef<Path>) {
        let cwd = cwd.as_ref();
        if self.session_cwd.as_deref() != Some(cwd) {
            self.session_cwd = Some(cwd.to_path_buf());
        }
    }
    /// Current activity within the turn, derived from in-flight state.
    ///
    /// Priority order (highest first):
    /// 1. External overrides: Retrying, AutoCompacting (from ExtNotification)
    /// 2. Known-blocking wait (task output / wait / sleep / foreground
    ///    subagent) — outranks Thinking, ToolRunning, and Responding.
    /// 3. Thinking (agent is in chain-of-thought)
    /// 4. ToolRunning (a tool call is pending / executing)
    /// 5. Responding (agent is streaming text)
    /// 6. None (nothing in-flight; the view turns this into Waiting(Model) or
    ///    Waiting(Subagent) while a turn is running)
    ///
    /// Retry and compaction states are set externally via
    /// `set_retry_activity()` / `set_compaction_activity()` since they
    /// come from ExtNotification, not from standard ACP SessionUpdate messages.
    ///
    /// When [`Self::session_cwd`] is set, execute activity titles omit a leading
    /// `cd <cwd> &&` / `;` that only restates the session working directory.
    pub fn activity(&self) -> Option<TurnActivity> {
        if self.retry_activity.is_some() {
            return self.retry_activity.clone();
        }
        if self.compaction_activity.is_some() {
            return self.compaction_activity.clone();
        }
        if let Some(waiting) = self.activity_known_blocking_wait() {
            return Some(waiting);
        }
        if self.current_thinking.is_some() {
            return Some(TurnActivity::Thinking);
        }
        if let Some(tool) = self
            .pending_tools
            .values()
            .min_by_key(|t| match tool_lifecycle(&t.base) {
                Some("running") | None => 0u8,
                Some("awaiting_approval") => 1u8,
                Some("queued") => 2u8,
                Some("backgrounded") => 3u8,
                _ => 4u8,
            })
        {
            let lifecycle_prefix = match tool_lifecycle(&tool.base) {
                Some("queued") => Some("Queued"),
                Some("awaiting_approval") => Some("Waiting approval"),
                Some("backgrounded") => Some("Backgrounded"),
                _ => None,
            };
            let base_description = tool
                .base
                .raw_input
                .as_ref()
                .and_then(|v| v.get("description"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(clamp_activity_subject)
                .or_else(|| system_tool_activity_description(&tool.base));
            let title = tool
                .base
                .raw_input
                .as_ref()
                .and_then(|v| v.get("command"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| tool.base.title.clone());
            let title = peeled_if_changed(&title, self.session_cwd.as_deref()).unwrap_or(title);
            let description = match (lifecycle_prefix, base_description) {
                (Some(prefix), Some(desc)) => {
                    Some(clamp_activity_subject(&format!("{prefix}: {desc}")))
                }
                (Some(prefix), None) => {
                    Some(clamp_activity_subject(&format!("{prefix}: {title}")))
                }
                (None, desc) => desc,
            };
            return Some(TurnActivity::ToolRunning { title, description });
        }
        if self.current_agent_msg.is_some() {
            return Some(TurnActivity::Responding);
        }
        None
    }
    /// Spinner activity for a suppressed blocking tool, or `None`. Instant
    /// task-output polls (`timeout_ms` 0/missing) and non-blocking
    /// `conversation_observe` (`wait: false` / omitted) are excluded.
    fn activity_known_blocking_wait(&self) -> Option<TurnActivity> {
        let reason = self.blocking_wait()?;
        if matches!(
            reason,
            WaitingReason::TaskOutput { waits: false, .. }
                | WaitingReason::ConversationObserve { waits: false, .. }
        ) {
            return None;
        }
        Some(TurnActivity::Waiting(reason))
    }
    /// Highest-priority blocking-tool wait currently in flight, if any.
    ///
    /// `blocking_waits` is a map (non-deterministic iteration order), so
    /// collapse it to a single reason by a fixed priority. In practice at most
    /// one blocking tool runs at a time; the ordering only matters for the
    /// degenerate multi-tool case.
    fn blocking_wait(&self) -> Option<WaitingReason> {
        self.blocking_waits
            .values()
            .min_by_key(|w| match &w.reason {
                WaitingReason::ConversationObserve { .. } => 0,
                WaitingReason::TaskOutput { .. } => 1,
                WaitingReason::Sleep => 2,
                WaitingReason::Model => 3,
                WaitingReason::AgentSwitch => 4,
                WaitingReason::Settling => 5,
                WaitingReason::ObservationUnknown => 6,
                WaitingReason::DeliveryPending => 7,
            })
            .map(|w| w.reason.clone())
    }
    /// Drop waits not registered under `current_stream` (stale earlier rounds,
    /// or an unknown `None` stream); co-batched same-stream waits survive.
    fn drop_stale_blocking_waits(&mut self, current_stream: Option<i64>) {
        self.blocking_waits
            .retain(|_, w| current_stream.is_some() && w.stream_start_ms == current_stream);
    }
    pub fn tool_title(&self, tool_call_id: &str) -> Option<&str> {
        self.pending_tools
            .get(tool_call_id)
            .map(|pending| pending.base.title.as_str())
    }
    /// Get the scrollback entry_id for a pending tool by tool_call_id.
    ///
    /// Used by demotion to find the execute block to swap.
    pub fn pending_tool_entry_id(&self, tool_call_id: &str) -> Option<EntryId> {
        self.pending_tools
            .get(tool_call_id)
            .and_then(|t| t.entry_id)
    }

    /// True if `tool_call_id` is currently tracked as pending, suppressed
    /// (e.g. `conversation_observe`, `task_board`, `conversation_spawn`), or
    /// background-deferred. Prevents live update handlers from re-emitting
    /// duplicate `ToolCall` starts on subsequent lifecycle transitions.
    pub fn has_active_tool(&self, tool_call_id: &str) -> bool {
        self.pending_tools.contains_key(tool_call_id)
            || self.suppressed_tools.contains(tool_call_id)
            || self.bg_deferred_tools.contains_key(tool_call_id)
    }

    pub fn claim_hook_occurrence(&mut self, occurrence_id: &str) -> bool {
        self.seen_hook_occurrences.insert(occurrence_id.to_owned())
    }

    pub fn observed_sampling_attempt(
        &self,
        request_id: &str,
        attempt: u32,
    ) -> Option<ObservedSamplingAttempt> {
        let key = SamplingAttemptKey {
            request_id: request_id.to_owned(),
            attempt,
        };
        if self.accepted_sampling_attempts.contains(&key) {
            return Some(ObservedSamplingAttempt::Accepted);
        }
        if self.discarded_sampling_attempts.contains(&key) {
            return Some(ObservedSamplingAttempt::Discarded);
        }
        if self.sampling_attempt.as_ref() == Some(&key)
            || self.sampling_preview_entries.contains_key(&key)
        {
            return Some(ObservedSamplingAttempt::Previewing);
        }
        None
    }

    pub fn tool_entry_id(
        &self,
        tool_call_id: &str,
        scrollback: &ScrollbackState,
    ) -> Option<EntryId> {
        self.tool_entries
            .get(tool_call_id)
            .copied()
            .flatten()
            .filter(|id| {
                scrollback
                    .get_by_id(*id)
                    .is_some_and(|entry| matches!(entry.block, RenderBlock::ToolCall(_)))
            })
    }

    pub fn attach_tool_hooks(
        &mut self,
        tool_call_id: &str,
        phase: crate::scrollback::blocks::tool::HookPhase,
        runs: Vec<crate::scrollback::blocks::tool::HookRunEntry>,
        scrollback: &mut ScrollbackState,
    ) {
        use crate::scrollback::blocks::tool::HookPhase;
        if let Some(id) = self.tool_entry_id(tool_call_id, scrollback) {
            scrollback.attach_hooks(id, phase, runs);
        } else if self.tool_entries.contains_key(tool_call_id) {
            let event = match phase {
                HookPhase::Pre => "pre_tool_use",
                HookPhase::Post => "post_tool_use",
            };
            scrollback.push_lifecycle_hooks(format!("{event} · {tool_call_id}"), runs);
        } else {
            let pending = self
                .pending_tool_hooks
                .entry(tool_call_id.to_owned())
                .or_default();
            match phase {
                HookPhase::Pre => pending.pre_hooks.extend(runs),
                HookPhase::Post => pending.post_hooks.extend(runs),
            }
        }
    }

    fn register_tool_entry(
        &mut self,
        tool_call_id: String,
        entry: Option<EntryId>,
        scrollback: &mut ScrollbackState,
    ) {
        use crate::scrollback::blocks::tool::HookPhase;
        self.tool_entries.insert(tool_call_id.clone(), entry);
        if let Some(pending) = self.pending_tool_hooks.remove(&tool_call_id) {
            for (phase, runs) in [
                (HookPhase::Pre, pending.pre_hooks),
                (HookPhase::Post, pending.post_hooks),
            ] {
                if !runs.is_empty() {
                    self.attach_tool_hooks(&tool_call_id, phase, runs, scrollback);
                }
            }
        }
    }

    pub fn restore_hook_history(
        &mut self,
        label: String,
        runs: Vec<crate::scrollback::blocks::tool::HookRunEntry>,
        annotations: Vec<String>,
        scrollback: &mut ScrollbackState,
    ) {
        self.hook_history_entry =
            Some(scrollback.append_hook_history(self.hook_history_entry, label, runs, annotations));
    }
    /// Remove a tool from pending_tools (for demotion swap).
    ///
    /// Called when an execute block is being swapped to a BgTask block.
    pub fn remove_pending_tool(&mut self, tool_call_id: &str) {
        self.pending_tools.remove(tool_call_id);
    }

    /// Advisory card currently attached to a tool row, if any (used to
    /// carry the ext-presented card across the in-place result replace).
    fn advisory_card_on_entry(
        &self,
        tool_call_id: &str,
        scrollback: &ScrollbackState,
    ) -> Option<crate::scrollback::blocks::tool::AdvisoryCard> {
        self.tool_entry_id(tool_call_id, scrollback)
            .and_then(|id| scrollback.get_by_id(id))
            .and_then(|entry| match &entry.block {
                RenderBlock::ToolCall(ToolCallBlock::Other(other)) => other.advisory.clone(),
                _ => None,
            })
    }

    /// Present an advisory question card on the `ask_user_question` row for
    /// `tool_call_id` — called by the ext handler BEFORE it acknowledges
    /// `Presented`, so the ACK always follows a renderable card. Upserts the
    /// existing row (duplicate ext delivery and the pre-result window merge
    /// into one card); pushes a registered row when the ToolCallUpdate has
    /// not landed yet. The row IS the storage — no pending registry.
    pub fn present_advisory_card(
        &mut self,
        source_session_id: &str,
        tool_call_id: &str,
        questions: Vec<tools::implementations::grow_build::ask_user_question::Question>,
        scrollback: &mut ScrollbackState,
    ) {
        use crate::scrollback::blocks::tool::{
            AdvisoryCard, AdvisoryCardStatus, AdvisoryReplyStatus,
        };
        let mut card = AdvisoryCard {
            source_session_id: source_session_id.to_owned(),
            tool_call_id: tool_call_id.to_owned(),
            questions,
            status: AdvisoryCardStatus::Presented,
            reply_status: AdvisoryReplyStatus::Unobserved,
            reply_open_intent: false,
        };
        if let Some(id) = self.tool_entry_id(tool_call_id, scrollback) {
            let existing = scrollback
                .get_by_id_mut(id)
                .and_then(|entry| match &mut entry.block {
                    RenderBlock::ToolCall(ToolCallBlock::Other(other)) => {
                        let previous = other.advisory.take();
                        entry.invalidate_cache();
                        Some(previous)
                    }
                    _ => None,
                });
            if let Some(previous) = existing {
                // Duplicate ext delivery merges into the SAME card: keep the
                // confirmed presentation and the human-reply projection — a
                // late re-presentation must not reset an answered state.
                if let Some(previous) = previous {
                    if previous.status == AdvisoryCardStatus::Confirmed {
                        card.status = AdvisoryCardStatus::Confirmed;
                    }
                    if previous.status == AdvisoryCardStatus::Failed {
                        card.status = AdvisoryCardStatus::Failed;
                    }
                    card.reply_status = previous.reply_status;
                    card.reply_open_intent = previous.reply_open_intent;
                }
                if let Some(entry) = scrollback.get_by_id_mut(id) {
                    if let RenderBlock::ToolCall(ToolCallBlock::Other(other)) = &mut entry.block {
                        other.advisory = Some(card);
                    }
                }
                scrollback.mark_height_dirty(id);
                return;
            }
        }
        let block = crate::scrollback::blocks::tool::OtherToolCallBlock::new(
            "ask_user_question",
            "advisory question",
        )
        .with_advisory_card(card);
        let id = scrollback.push_block(RenderBlock::ToolCall(ToolCallBlock::Other(block)));
        self.register_tool_entry(tool_call_id.to_owned(), Some(id), scrollback);
    }
    /// Get the tool_call_id of the currently running Execute tool, if any.
    ///
    /// Used by demotion (Ctrl+B) to know which tool to background.
    /// Returns None if no Execute tool is currently pending.
    pub fn running_execute_tool_call_id(&self) -> Option<&str> {
        self.pending_tools
            .iter()
            .find(|(_, tool)| tool.base.kind == event_model::ToolKind::Execute && tool.entry_id.is_some())
            .map(|(id, _)| id.as_str())
    }
    /// Set a compaction-related activity override.
    ///
    /// Called by the ACP handler when `ExtNotification` compaction events
    /// arrive. Cleared automatically by `finish_turn()`.
    pub fn set_compaction_activity(&mut self, activity: Option<TurnActivity>) {
        self.compaction_activity = activity;
    }
    /// Record a completed compaction notice in scrollback immediately in chronological order.
    ///
    /// When background compaction settles concurrently with an actively open uncommitted
    /// streaming preview (`current_thinking` or `current_agent_msg`), inserts before the
    /// earliest contiguous uncommitted preview entry of the active sampling attempt so
    /// `current_agent_msg` stays at `is_last == true` in `pager-minimal` (preventing premature
    /// print-once commits, dropped trailing deltas, or permanently printed retry-discarded
    /// drafts) without ever jumping backwards across earlier completed tool calls or committed
    /// blocks. Otherwise appends immediately at the scrollback tail.
    pub fn record_compaction_block(
        &mut self,
        block: RenderBlock,
        scrollback: &mut ScrollbackState,
    ) {
        let active_anchor = [self.current_thinking, self.current_agent_msg]
            .into_iter()
            .flatten()
            .filter(|&id| !scrollback.is_committed(id))
            .filter_map(|id| scrollback.index_of_id(id).map(|idx| (idx, id)))
            .min_by_key(|(idx, _)| *idx);

        let Some((mut anchor_idx, mut anchor_id)) = active_anchor else {
            scrollback.push_block(block);
            return;
        };

        if let Some(preview_ids) = self
            .sampling_attempt
            .as_ref()
            .and_then(|key| self.sampling_preview_entries.get(key))
        {
            while anchor_idx > 0 {
                let prev_idx = anchor_idx - 1;
                let Some(prev_entry) = scrollback.get(prev_idx) else {
                    break;
                };
                if scrollback.is_committed(prev_entry.id) || !preview_ids.contains(&prev_entry.id) {
                    break;
                }
                anchor_idx = prev_idx;
                anchor_id = prev_entry.id;
            }
        }

        scrollback.insert_block_before(anchor_id, block);
    }
    /// Set a retry-related activity override.
    ///
    /// Called by the ACP handler when `ExtNotification` `RetryState::Retrying`
    /// arrives. Auto-cleared when normal streaming data resumes (in
    /// `handle_update`) and on `finish_turn()`.
    pub fn set_retry_activity(&mut self, activity: Option<TurnActivity>) {
        self.retry_activity = activity;
    }
    /// Take pending ACP commands, if any. Returns `None` if no update arrived
    /// since the last drain.
    ///
    /// The caller is the single drain site: it copies the commands to
    /// `AgentSession.available_commands` and bumps the generation counter.
    pub fn take_pending_host_commands(&mut self) -> Option<Vec<event_model::AvailableCommand>> {
        self.pending_host_commands.take()
    }
    /// Take the agent's most recently advertised tool list, if any.
    ///
    /// Drained alongside `take_pending_host_commands()` -- the same
    /// `AvailableCommandsUpdate` carries both. `None` means the shell
    /// didn't include a `meta.tools` field (older shell, or no update
    /// since last drain).
    pub fn take_pending_runtime_tools(&mut self) -> Option<Vec<String>> {
        self.pending_runtime_tools.take()
    }
    pub fn behavior_availability(&self) -> Option<&tools::types::BehaviorAvailability> {
        self.behavior_availability.as_ref()
    }
    pub fn set_behavior_availability(&mut self, availability: tools::types::BehaviorAvailability) {
        self.behavior_availability = Some(availability);
    }
    pub fn clear_behavior_availability(&mut self) {
        self.behavior_availability = None;
    }
    /// Accept a versioned Behavior availability projection only when its revision is strictly
    /// newer than the latest accepted projection (or when none has been accepted yet).
    pub fn apply_behavior_availability(
        &mut self,
        availability: tools::types::BehaviorAvailability,
    ) -> bool {
        let is_newer = self
            .behavior_availability
            .as_ref()
            .is_none_or(|current| availability.revision > current.revision);
        if is_newer {
            self.behavior_availability = Some(availability);
        }
        is_newer
    }
    pub fn update_behavior_availability_current(&mut self, current: tools::types::BehaviorId) {
        if let Some(ref mut avail) = self.behavior_availability {
            avail.current = current;
        }
    }
    /// Drain Edit entry ids that need a background full-file HL job.
    pub fn take_pending_edit_hl(&mut self) -> Vec<EntryId> {
        std::mem::take(&mut self.pending_edit_hl)
    }
    /// Whether `block` is a successful Edit with hunks (worth a full-file HL job).
    fn edit_wants_file_hl(block: &RenderBlock) -> bool {
        matches!(
            block,
            RenderBlock::ToolCall(ToolCallBlock::Edit(edit))
                if edit.error.is_none() && !edit.hunks.is_empty()
        )
    }
    /// Stash `entry_id` for live successful Edits with hunks. Skips replay
    /// because a resume replays every historical edit at once — queueing them
    /// would thundering-herd N full-file jobs — and replayed edits' files may
    /// have changed on disk since, so the styles would not match the hunks.
    fn queue_edit_hl_if_needed(&mut self, entry_id: EntryId, block: &RenderBlock, is_replay: bool) {
        if !is_replay && Self::edit_wants_file_hl(block) {
            self.pending_edit_hl.push(entry_id);
        }
    }
    /// Push a completed tool block, queue its edit-HL upgrade if warranted, and
    /// clear the running state — the shared tail of every completed-tool path.
    /// Evaluates the predicate before `push_block` consumes the block, so the
    /// entry needs no re-fetch.
    ///
    /// The returned id may no longer be in the scrollback: a completed Edit
    /// can coalesce into an adjacent earlier Edit of the same file.
    fn finish_completed_tool(
        &mut self,
        tool_call_id: String,
        block: RenderBlock,
        scrollback: &mut ScrollbackState,
        is_replay: bool,
    ) -> EntryId {
        let wants_hl = Self::edit_wants_file_hl(&block);
        // An advisory card row registered by `present_advisory_card` before
        // the tool event landed IS the row for this call: confirm it in
        // place instead of pushing a duplicate row.
        let existing_advisory_row = self
            .tool_entries
            .get(&tool_call_id)
            .copied()
            .flatten()
            .filter(|id| {
                scrollback.get_by_id(*id).is_some_and(|entry| {
                    matches!(
                        &entry.block,
                        RenderBlock::ToolCall(ToolCallBlock::Other(other))
                            if other.advisory.is_some()
                    )
                })
            });
        let id = if let Some(id) = existing_advisory_row {
            scrollback.replace_tool_block(id, block, None);
            scrollback.mark_height_dirty(id);
            id
        } else {
            scrollback.push_block(block)
        };
        self.register_tool_entry(tool_call_id, Some(id), scrollback);
        if !is_replay && wants_hl {
            self.pending_edit_hl.push(id);
        }
        scrollback.finish_running(id);
        self.try_coalesce_edit(id, scrollback, is_replay);
        id
    }
    /// The Edit block of `entry` if it qualifies for coalescing with an
    /// adjacent same-file Edit: completed successfully with hunks, a
    /// trustworthy one-liner summary, and free of per-entry attachments a
    /// merge would misplace.
    fn coalescable_edit(entry: &ScrollbackEntry) -> Option<&EditToolCallBlock> {
        if entry.is_running || entry.is_pending_user_input || entry.hook_data.is_some() {
            return None;
        }
        let RenderBlock::ToolCall(ToolCallBlock::Edit(edit)) = &entry.block else {
            return None;
        };
        (edit.error.is_none() && !edit.hunks.is_empty() && !edit.summary_untrusted).then_some(edit)
    }
    /// Whether the completed Edit entries `earlier` and `later` target the
    /// same file and may merge into one block.
    fn edits_can_merge(
        &self,
        scrollback: &ScrollbackState,
        earlier: EntryId,
        later: EntryId,
    ) -> bool {
        if scrollback.is_committed(earlier) || scrollback.is_committed(later) {
            return false;
        }
        let (Some(a), Some(b)) = (
            scrollback
                .get_by_id(earlier)
                .and_then(Self::coalescable_edit),
            scrollback.get_by_id(later).and_then(Self::coalescable_edit),
        ) else {
            return false;
        };
        if a.prefix != b.prefix {
            return false;
        }
        let cwd = self.session_cwd.as_deref();
        let resolve = |p: &str| crate::render::tool_paths::resolve_tool_path_target(p, cwd);
        match (resolve(&a.path), resolve(&b.path)) {
            (Some(pa), Some(pb)) => pa == pb,
            (None, None) => a.path == b.path,
            _ => false,
        }
    }
    /// Coalesce the just-completed Edit at `entry_id` with strictly adjacent
    /// completed Edits of the same file, so back-to-back edits render as one
    /// block with a summed diffstat. The earlier entry always survives.
    ///
    /// Checks the previous neighbor (sequential completions) and the next one
    /// (parallel calls can complete out of push order, so the pair only
    /// becomes mergeable when the earlier call lands). Loops so runs of 3+
    /// collapse pairwise.
    ///
    /// Coalescing is structural and ingestion-time only; presentation choices
    /// never split or merge transcript rows after they land.
    fn try_coalesce_edit(
        &mut self,
        entry_id: EntryId,
        scrollback: &mut ScrollbackState,
        is_replay: bool,
    ) {
        if scrollback
            .get_by_id(entry_id)
            .and_then(Self::coalescable_edit)
            .is_none()
        {
            return;
        }
        let mut survivor = entry_id;
        loop {
            let Some(idx) = scrollback.index_of_id(survivor) else {
                return;
            };
            let prev_id = idx
                .checked_sub(1)
                .and_then(|i| scrollback.get(i))
                .map(|e| e.id);
            if let Some(prev_id) = prev_id
                && self.edits_can_merge(scrollback, prev_id, survivor)
            {
                self.merge_edit_entries(prev_id, survivor, scrollback, is_replay);
                survivor = prev_id;
                continue;
            }
            let next_id = scrollback.get(idx + 1).map(|e| e.id);
            if let Some(next_id) = next_id
                && self.edits_can_merge(scrollback, survivor, next_id)
            {
                self.merge_edit_entries(survivor, next_id, scrollback, is_replay);
                continue;
            }
            return;
        }
    }
    /// Append `removed`'s hunks onto `survivor` (the earlier entry) —
    /// stitching overlapping/adjacent ones into unified hunks — and drop
    /// `removed` from the scrollback and the edit-HL queue.
    fn merge_edit_entries(
        &mut self,
        survivor: EntryId,
        removed: EntryId,
        scrollback: &mut ScrollbackState,
        is_replay: bool,
    ) {
        let (removed_hunks, removed_edit_count) =
            match scrollback.get_by_id(removed).map(|e| &e.block) {
                Some(RenderBlock::ToolCall(ToolCallBlock::Edit(edit))) => {
                    (edit.hunks.clone(), edit.edit_count)
                }
                _ => return,
            };
        if let Some(entry) = scrollback.get_by_id_mut(survivor) {
            if let RenderBlock::ToolCall(ToolCallBlock::Edit(edit)) = &mut entry.block {
                let merged_edit_count = edit.edit_count + removed_edit_count;
                let mut hunks = std::mem::take(&mut edit.hunks);
                hunks.extend(removed_hunks);
                edit.set_hunks(crate::diff::stitch_overlapping_hunks(hunks));
                edit.edit_count = merged_edit_count;
                edit.highlight = EditHighlightPhase::HunkOnly;
            }
            entry.invalidate_cache();
        }
        scrollback.mark_structurally_dirty(survivor);
        scrollback.remove_entry(removed);
        for entry_id in self.tool_entries.values_mut() {
            if *entry_id == Some(removed) {
                *entry_id = Some(survivor);
            }
        }
        self.pending_edit_hl.retain(|id| *id != removed);
        if !is_replay && !self.pending_edit_hl.contains(&survivor) {
            self.pending_edit_hl.push(survivor);
        }
    }

    fn sampling_key(meta: &NotificationMeta) -> Option<SamplingAttemptKey> {
        // Replay contains only durably accepted ACP projections. Historical
        // attribution is evidence, not an invitation to reopen a live preview.
        if meta.is_replay {
            return None;
        }
        match (&meta.sampling_request_id, meta.sampling_attempt) {
            (Some(request_id), Some(attempt)) => Some(SamplingAttemptKey {
                request_id: request_id.clone(),
                attempt,
            }),
            _ => None,
        }
    }

    fn prepare_sampling_preview(
        &mut self,
        meta: &NotificationMeta,
        scrollback: &mut ScrollbackState,
    ) -> Option<SamplingAttemptKey> {
        let Some(key) = Self::sampling_key(meta) else {
            // An untagged ACP chunk must not append to a tagged preview. Cut
            // the active preview boundary while leaving its entry tracked for
            // a possible later discard.
            if self.sampling_attempt.is_some() {
                if self.current_thinking.is_some() {
                    self.finish_thinking(scrollback);
                }
                if let Some(agent_id) = self.current_agent_msg.take() {
                    scrollback.finish_running(agent_id);
                }
                self.sampling_attempt = None;
            }
            return None;
        };
        if self.sampling_preview_rejected(&key) {
            return Some(key);
        }
        if self.sampling_attempt.as_ref() != Some(&key) {
            if self.current_thinking.is_some() {
                self.finish_thinking(scrollback);
            }
            if let Some(agent_id) = self.current_agent_msg.take() {
                scrollback.finish_running(agent_id);
            }
            self.sampling_attempt = Some(key.clone());
        }
        Some(key)
    }

    fn sampling_preview_rejected(&self, key: &SamplingAttemptKey) -> bool {
        self.discarded_sampling_attempts.contains(key)
            || self.accepted_sampling_attempts.contains(key)
            || self
                .sampling_attempt_watermark
                .get(&key.request_id)
                .is_some_and(|latest| *latest > key.attempt)
            || self.sampling_attempt.as_ref().is_some_and(|active| {
                active.request_id == key.request_id && active.attempt > key.attempt
            })
    }

    fn note_sampling_attempt(&mut self, key: &SamplingAttemptKey) {
        self.sampling_attempt_watermark
            .entry(key.request_id.clone())
            .and_modify(|latest| *latest = (*latest).max(key.attempt))
            .or_insert(key.attempt);
    }

    fn remember_sampling_preview(&mut self, key: &SamplingAttemptKey, entry_id: EntryId) {
        let entries = self
            .sampling_preview_entries
            .entry(key.clone())
            .or_default();
        if !entries.contains(&entry_id) {
            entries.push(entry_id);
        }
    }

    /// Whether this tracker still owns a live, unconfirmed sampling preview.
    /// A reconnect must full-replay such a session: the reconnect cursor may
    /// point past an interleaved durable update while the stashed tracker still
    /// contains the provisional entry.
    pub fn has_unconfirmed_sampling_preview(&self) -> bool {
        self.sampling_attempt.is_some() || !self.sampling_preview_entries.is_empty()
    }

    /// Resolve a disconnected preview without changing independently admitted
    /// content. The old tracker retains entry ownership until this boundary.
    pub(crate) fn discard_unconfirmed_sampling_preview(
        &mut self,
        scrollback: &mut ScrollbackState,
    ) {
        let mut keys: HashSet<_> = self.sampling_preview_entries.keys().cloned().collect();
        keys.extend(self.sampling_attempt.clone());
        for key in keys {
            self.handle_sampling_attempt(
                key.request_id,
                key.attempt,
                SamplingAttemptState::Discarded,
                scrollback,
            );
        }
    }

    /// Apply the logical sampler attempt lifecycle. Discard removes
    /// only preview entries created under the matching attempt; canonical
    /// tool results and unrelated notifications are never tracked here.
    pub fn handle_sampling_attempt(
        &mut self,
        request_id: String,
        attempt: u32,
        state: SamplingAttemptState,
        scrollback: &mut ScrollbackState,
    ) -> bool {
        let key = SamplingAttemptKey {
            request_id,
            attempt,
        };
        match state {
            SamplingAttemptState::Started => {
                if self.sampling_preview_rejected(&key) {
                    return false;
                }
                self.note_sampling_attempt(&key);
                if self.sampling_attempt.as_ref() != Some(&key) {
                    if self.current_thinking.is_some() {
                        self.finish_thinking(scrollback);
                    }
                    if let Some(agent_id) = self.current_agent_msg.take() {
                        scrollback.finish_running(agent_id);
                    }
                    self.sampling_attempt = Some(key);
                }
                false
            }
            SamplingAttemptState::Discarded => {
                if self.accepted_sampling_attempts.contains(&key) {
                    return false;
                }
                self.note_sampling_attempt(&key);
                self.discarded_sampling_attempts.insert(key.clone());
                let entry_ids = self
                    .sampling_preview_entries
                    .remove(&key)
                    .unwrap_or_default();
                let mut changed = false;
                for entry_id in &entry_ids {
                    changed |= scrollback.remove_entry(*entry_id);
                }
                if self
                    .current_agent_msg
                    .is_some_and(|id| entry_ids.contains(&id))
                {
                    self.current_agent_msg = None;
                }
                if self
                    .current_thinking
                    .is_some_and(|id| entry_ids.contains(&id))
                {
                    self.current_thinking = None;
                    self.last_thinking_elapsed_ms = None;
                }
                if self.sampling_attempt.as_ref() == Some(&key) {
                    self.sampling_attempt = None;
                }
                changed
            }
            SamplingAttemptState::Accepted => {
                self.note_sampling_attempt(&key);
                self.accepted_sampling_attempts.insert(key.clone());
                self.sampling_preview_entries.remove(&key);
                if self.sampling_attempt.as_ref() == Some(&key) {
                    self.sampling_attempt = None;
                }
                false
            }
        }
    }

    /// Process a single SessionUpdate, mutating the scrollback.
    ///
    /// The `meta` carries server-side timestamps used for thinking elapsed time.
    /// Returns true if the scrollback was modified (needs redraw).
    pub fn handle_update(
        &mut self,
        update: event_model::SessionUpdate,
        meta: &NotificationMeta,
        scrollback: &mut ScrollbackState,
    ) -> bool {
        if !meta.is_replay {
            debug!(
                target: crate::tracing::ACP_UPDATE_TARGET,
                "[acp] {} | {}",
                update_summary(&update),
                meta_summary(meta),
            );
        }
        let is_sampling_preview = matches!(
            &update,
            event_model::SessionUpdate::AgentMessageChunk(_) | event_model::SessionUpdate::AgentThoughtChunk(_)
        );
        if is_sampling_preview
            && meta.replace_sampling_preview
            && let Some(key) = Self::sampling_key(meta)
        {
            // Reconnect may have replaced the transcript while this attempt was
            // still provisional. Remove only its provisional entries; unrelated
            // tools/notices and committed responses retain their original order.
            let ids = self
                .sampling_preview_entries
                .remove(&key)
                .unwrap_or_default();
            for id in &ids {
                scrollback.remove_entry(*id);
            }
            if self.current_agent_msg.is_some_and(|id| ids.contains(&id)) {
                self.current_agent_msg = None;
            }
            if self.current_thinking.is_some_and(|id| ids.contains(&id)) {
                self.current_thinking = None;
                self.last_thinking_elapsed_ms = None;
            }
            if self.sampling_attempt.as_ref() == Some(&key) {
                self.sampling_attempt = None;
            }
        }
        if is_sampling_preview
            && let Some(key) = Self::sampling_key(meta)
            && self.sampling_preview_rejected(&key)
        {
            return false;
        }
        if self.retry_activity.is_some() {
            self.retry_activity = None;
        }
        if let Some(new_start) = meta.stream_start_ms {
            if self
                .last_stream_start_ms
                .is_some_and(|prev| prev != new_start)
            {
                let thinking_has_content = self
                    .current_thinking
                    .and_then(|id| scrollback.get_by_id(id))
                    .is_some_and(|e| {
                        if let RenderBlock::Thinking(t) = &e.block {
                            !t.text().is_empty()
                        } else {
                            false
                        }
                    });
                if thinking_has_content {
                    self.finish_thinking(scrollback);
                }
                if let Some(agent_id) = self.current_agent_msg.take() {
                    scrollback.finish_running(agent_id);
                }
                if !meta.is_replay
                    && self.current_thinking.is_none()
                    && self.activity_known_blocking_wait().is_none()
                {
                    self.pre_create_thinking(scrollback);
                }
            }
            self.last_stream_start_ms = Some(new_start);
        }
        match update {
            event_model::SessionUpdate::AgentMessageChunk(chunk) => {
                let key = self.prepare_sampling_preview(meta, scrollback);
                if key
                    .as_ref()
                    .is_some_and(|key| self.sampling_preview_rejected(key))
                {
                    return false;
                }
                self.blocking_waits.clear();
                let changed = self.handle_agent_chunk(chunk, meta, scrollback);
                if let (Some(key), Some(entry_id)) = (key, self.current_agent_msg)
                    && changed
                {
                    self.remember_sampling_preview(&key, entry_id);
                }
                changed
            }
            event_model::SessionUpdate::AgentThoughtChunk(thought) => {
                let key = self.prepare_sampling_preview(meta, scrollback);
                if key
                    .as_ref()
                    .is_some_and(|key| self.sampling_preview_rejected(key))
                {
                    return false;
                }
                self.drop_stale_blocking_waits(meta.stream_start_ms);
                let changed = self.handle_thought_chunk(thought, meta, scrollback);
                if let (Some(key), Some(entry_id)) = (key, self.current_thinking)
                    && changed
                {
                    self.remember_sampling_preview(&key, entry_id);
                }
                changed
            }
            event_model::SessionUpdate::ToolCall(tc) => {
                self.handle_tool_call(tc, scrollback, meta.is_replay)
            }
            event_model::SessionUpdate::ToolCallUpdate(tcu) => {
                self.handle_tool_call_update(tcu, scrollback, meta.is_replay)
            }
            event_model::SessionUpdate::UserMessageChunk(chunk) => {
                self.handle_user_message(chunk, meta, scrollback)
            }
            event_model::SessionUpdate::AvailableCommandsUpdate(update) => {
                if let Some(t) = parse_tools_meta(update.meta.as_ref()) {
                    self.pending_runtime_tools = Some(t);
                }
                if let Some(availability) = parse_behavior_availability_meta(update.meta.as_ref()) {
                    let is_newer = self
                        .behavior_availability
                        .as_ref()
                        .is_none_or(|current| availability.revision > current.revision);
                    if is_newer {
                        self.behavior_availability = Some(availability);
                    }
                }
                self.pending_host_commands = Some(update.available_commands);
                true
            }
            event_model::SessionUpdate::Plan(_) | event_model::SessionUpdate::CurrentModeUpdate(_) => false,
        }
    }
    /// Offline input boundaries have no authority to finish a tool. Keep its
    /// identity available for a later persisted ToolCallUpdate.
    pub(crate) fn handle_transcript_update(
        &mut self,
        update: event_model::SessionUpdate,
        meta: &NotificationMeta,
        scrollback: &mut ScrollbackState,
    ) {
        let pending = matches!(&update, event_model::SessionUpdate::UserMessageChunk(_))
            .then(|| std::mem::take(&mut self.pending_tools));
        self.handle_update(update, meta, scrollback);
        if let Some(pending) = pending {
            self.pending_tools.extend(pending);
        }
    }

    pub(crate) fn finish_transcript_turn(&mut self, scrollback: &mut ScrollbackState) {
        let pending = std::mem::take(&mut self.pending_tools);
        let suppressed = std::mem::take(&mut self.suppressed_tools);
        let orphan_updates = std::mem::take(&mut self.orphan_updates);
        self.finish_turn(scrollback);
        self.pending_tools = pending;
        self.suppressed_tools = suppressed;
        self.orphan_updates = orphan_updates;
    }

    pub(crate) fn unresolved_transcript_tools(&self) -> usize {
        self.pending_tools
            .values()
            .filter(|tool| tool.entry_id.is_some())
            .count()
    }

    /// Start a new transcript without discarding the session's control projection.
    pub(crate) fn fresh_transcript(&self) -> Self {
        let mut tracker = Self::new();
        tracker.historical_thinking = self.historical_thinking;
        tracker.behavior_availability = self.behavior_availability.clone();
        tracker
    }

    /// Close active streaming thinking and assistant message entries before inserting a
    /// mid-turn interjection, sealing the interrupted `sampling_attempt` so late buffered
    /// deltas from the aborted request are dropped instead of splitting a Thinking block
    /// across the user prompt bubble, while preserving `pending_tools` (e.g. an active
    /// `conversation_observe` wait) so their later completion updates still settle cleanly.
    pub(crate) fn finish_streaming_for_interjection(&mut self, scrollback: &mut ScrollbackState) {
        self.finish_thinking(scrollback);
        if let Some(agent_id) = self.current_agent_msg.take() {
            scrollback.finish_running(agent_id);
        }
        if let Some(active) = self.sampling_attempt.take() {
            self.sampling_preview_entries.remove(&active);
            self.accepted_sampling_attempts.insert(active);
        }
    }

    /// Discard untagged active streaming thinking/text blocks when a retry arrives
    /// without a `requestRef` identity.
    pub(crate) fn discard_active_streaming_draft(&mut self, scrollback: &mut ScrollbackState) -> bool {
        let mut changed = false;
        if let Some(thinking_id) = self.current_thinking.take() {
            changed |= scrollback.remove_entry(thinking_id);
            self.last_thinking_elapsed_ms = None;
        }
        if let Some(agent_id) = self.current_agent_msg.take() {
            changed |= scrollback.remove_entry(agent_id);
        }
        changed
    }

    /// Called when PromptResponse is received (turn complete).
    pub fn finish_turn(&mut self, scrollback: &mut ScrollbackState) {
        self.finish_thinking(scrollback);
        // A turn fence leaves no future tool owner for unresolved live hooks.
        // Preserve their evidence without guessing a nearby tool row.
        let unresolved = self.pending_tool_hooks.keys().cloned().collect::<Vec<_>>();
        for tool_call_id in unresolved {
            self.register_tool_entry(tool_call_id, None, scrollback);
        }
        if let Some(agent_id) = self.current_agent_msg.take() {
            scrollback.finish_running(agent_id);
        }
        for (_, pending) in self.pending_tools.drain() {
            if let Some(entry_id) = pending.entry_id {
                scrollback.finish_running(entry_id);
            }
        }
        self.last_thinking_elapsed_ms = None;
        self.last_stream_start_ms = None;
        self.compaction_activity = None;
        self.retry_activity = None;
        self.sampling_attempt = None;
        self.sampling_preview_entries.clear();
        self.discarded_sampling_attempts.clear();
        self.accepted_sampling_attempts.clear();
        self.sampling_attempt_watermark.clear();
        self.suppressed_tools.clear();
        self.blocking_waits.clear();
        self.orphan_updates.clear();
    }
    /// Finish the current thinking block, passing elapsed time to the entry.
    ///
    /// Empty thinking blocks (pre-created but never received content) are
    /// removed from scrollback — they'd show a misleading "Thought for 0.0s".
    /// Only blocks that received actual thinking tokens are kept.
    fn finish_thinking(&mut self, scrollback: &mut ScrollbackState) {
        if let Some(thinking_id) = self.current_thinking.take() {
            let is_empty = scrollback.get_by_id(thinking_id).is_some_and(
                |e| matches!(&e.block, RenderBlock::Thinking(t) if t.text().is_empty()),
            );
            if is_empty {
                scrollback.remove_entry(thinking_id);
            } else {
                scrollback.finish_running_with_time(thinking_id, self.last_thinking_elapsed_ms);
            }
            self.last_thinking_elapsed_ms = None;
        }
    }
    /// Pre-create a thinking block so "Thinking…" appears immediately
    /// when the turn starts, before the first ThinkingDelta arrives.
    ///
    /// The tracker's `current_thinking` is set so subsequent ThinkingDelta
    /// chunks append to this entry instead of creating a new one.
    /// No-op when `show_thinking_blocks` is off.
    pub fn pre_create_thinking(&mut self, scrollback: &mut ScrollbackState) {
        if !crate::appearance::cache::load_show_thinking_blocks() {
            return;
        }
        if self.current_thinking.is_none() {
            let block = RenderBlock::thinking_streaming();
            let entry_id = scrollback.push_block(block);
            scrollback.set_last_running(true);
            self.current_thinking = Some(entry_id);
        }
    }
    /// Handle an agent message chunk (streaming text).
    fn handle_agent_chunk(
        &mut self,
        chunk: event_model::ContentChunk,
        meta: &NotificationMeta,
        scrollback: &mut ScrollbackState,
    ) -> bool {
        self.finish_thinking(scrollback);
        let text = extract_text_from_content(&chunk.content);
        if text.is_empty() {
            return false;
        }
        if self.current_agent_msg.is_none() && text.trim().is_empty() {
            tracing::warn!(
                text = %text.escape_debug(),
                "ignoring whitespace-only agent message chunk (no prior content)"
            );
            return false;
        }
        let is_new = self.current_agent_msg.is_none();
        let id = *self.current_agent_msg.get_or_insert_with(|| {
            let entry_id = scrollback.start_streaming_agent();
            scrollback.set_last_running(true);
            entry_id
        });
        if is_new
            && let Some(ts_ms) = meta.agent_timestamp_ms
            && let Some(entry) = scrollback.get_by_id_mut(id)
        {
            entry.created_at = Some(utc_ms_to_local(ts_ms));
        }
        if meta.is_replay {
            scrollback.push_chunk_to_agent_deferred(id, &text)
        } else {
            scrollback.push_chunk_to_agent(id, &text)
        }
    }
    /// Handle an agent thought chunk (streaming thinking).
    fn handle_thought_chunk(
        &mut self,
        thought: event_model::ContentChunk,
        meta: &NotificationMeta,
        scrollback: &mut ScrollbackState,
    ) -> bool {
        if !self.historical_thinking && !crate::appearance::cache::load_show_thinking_blocks() {
            return false;
        }
        let text = match &thought.content {
            event_model::ContentBlock::Text(t) => &t.text,
            _ => return false,
        };
        if text.is_empty() {
            return false;
        }
        let is_replay = meta.is_replay;
        let id = *self.current_thinking.get_or_insert_with(|| {
            let block = if is_replay {
                RenderBlock::thinking_streaming_replay()
            } else {
                RenderBlock::thinking_streaming()
            };
            let entry_id = scrollback.push_block(block);
            scrollback.set_last_running(true);
            entry_id
        });
        if let (Some(agent_ts), Some(stream_start)) =
            (meta.agent_timestamp_ms, meta.stream_start_ms)
        {
            self.last_thinking_elapsed_ms = Some(agent_ts - stream_start);
        }
        if meta.is_replay {
            scrollback.push_chunk_to_thinking_deferred(id, text)
        } else {
            scrollback.push_chunk_to_thinking(id, text)
        }
    }
    /// Handle a tool call start.
    fn handle_tool_call(
        &mut self,
        tc: event_model::ToolCall,
        scrollback: &mut ScrollbackState,
        is_replay: bool,
    ) -> bool {
        self.finish_thinking(scrollback);
        if let Some(agent_id) = self.current_agent_msg.take() {
            scrollback.finish_running(agent_id);
        }
        if is_todo_tool(&tc)
            || is_bg_plumbing_tool(&tc)
            || is_conversation_spawn_tool(&tc)
            || is_conversation_observe_tool(&tc)
            || is_goal_tool(&tc)
            || is_scheduler_tool(&tc)
        {
            if let Some(reason) = blocking_wait_reason(&tc) {
                self.blocking_waits.insert(
                    tc.tool_call_id.0.to_string(),
                    BlockingWait {
                        reason,
                        stream_start_ms: self.last_stream_start_ms,
                    },
                );
            }
            let had_pending_hooks = self
                .pending_tool_hooks
                .contains_key(tc.tool_call_id.0.as_ref());
            self.register_tool_entry(tc.tool_call_id.0.to_string(), None, scrollback);
            self.suppressed_tools.insert(tc.tool_call_id.0.to_string());
            return had_pending_hooks;
        }
        let tc_id = tc.tool_call_id.0.to_string();
        if let Some(orphan) = self.orphan_updates.remove(&tc_id) {
            let merged = merge_tool_call_update(tc, orphan);
            let mut block = tool_call_to_block(&merged, self.session_cwd.as_deref());
            let previous = self.advisory_card_on_entry(&tc_id, scrollback);
            apply_advisory_result(&mut block, &merged, previous);
            self.finish_completed_tool(tc_id, block, scrollback, is_replay);
            return true;
        }
        let is_completed = matches!(
            tc.status,
            event_model::ToolCallStatus::Completed | event_model::ToolCallStatus::Failed
        );
        if is_completed {
            let mut block = tool_call_to_block(&tc, self.session_cwd.as_deref());
            let previous = self.advisory_card_on_entry(&tc_id, scrollback);
            apply_advisory_result(&mut block, &tc, previous);
            self.finish_completed_tool(tc_id, block, scrollback, is_replay);
        } else {
            // Ext-presented advisory card row already registered for this
            // call (ext raced ahead of the ToolCall event): fold the pending
            // tool state into that same row instead of a second one.
            let existing_advisory_row =
                self.tool_entries
                    .get(&tc_id)
                    .copied()
                    .flatten()
                    .filter(|id| {
                        scrollback.get_by_id(*id).is_some_and(|entry| {
                            matches!(
                                &entry.block,
                                RenderBlock::ToolCall(ToolCallBlock::Other(other))
                                    if other.advisory.is_some()
                            )
                        })
                    });
            let (id, card) = if let Some(id) = existing_advisory_row {
                let card = scrollback
                    .get_by_id_mut(id)
                    .and_then(|entry| match &mut entry.block {
                        RenderBlock::ToolCall(ToolCallBlock::Other(other)) => {
                            let card = other.advisory.take();
                            entry.invalidate_cache();
                            card
                        }
                        _ => None,
                    });
                // Build per-branch: `block` moved here must not flow through
                // the tuple into the push path below.
                let block = tool_call_to_block(&tc, self.session_cwd.as_deref());
                scrollback.replace_tool_block(id, block, None);
                (Some(id), card)
            } else {
                (None, None)
            };
            let id = match id {
                Some(id) => id,
                None => scrollback.push_block(tool_call_to_block(&tc, self.session_cwd.as_deref())),
            };
            if let Some(card) = card
                && let Some(entry) = scrollback.get_by_id_mut(id)
                && let RenderBlock::ToolCall(ToolCallBlock::Other(other)) = &mut entry.block
            {
                other.advisory = Some(card);
                entry.invalidate_cache();
            }
            scrollback.mark_height_dirty(id);
            self.register_tool_entry(tc_id.clone(), Some(id), scrollback);
            scrollback.set_entry_running_with_clock(id, true, !is_replay);
            // Offline replay uses persisted facts for elapsed time. A local
            // start instant would freeze the player's scaled wall duration as
            // though it were the original tool runtime.
            let started_at = (!is_replay).then(std::time::Instant::now);
            self.pending_tools.insert(
                tc_id,
                PendingTool {
                    entry_id: Some(id),
                    base: tc,
                    utf8_decoder: Utf8Decoder::default(),
                    started_at,
                },
            );
        }
        true
    }
    /// Handle a tool call update (streaming output or completion).
    fn handle_tool_call_update(
        &mut self,
        tcu: event_model::ToolCallUpdate,
        scrollback: &mut ScrollbackState,
        is_replay: bool,
    ) -> bool {
        let tc_id_str = tcu.tool_call_id.0.to_string();
        if self.bg_deferred_tools.contains_key(&tc_id_str) {
            return false;
        }
        if self.suppressed_tools.contains(&tc_id_str) {
            if let Some(ref raw_input) = tcu.fields.raw_input
                && let Some(wait) = self.blocking_waits.get_mut(&tc_id_str)
            {
                match &mut wait.reason {
                    WaitingReason::ConversationObserve {
                        conversation_ids,
                        waits,
                        ..
                    } => {
                        let extracted = conversation_ids_from_raw_input(raw_input);
                        if !extracted.is_empty() {
                            *conversation_ids = extracted;
                        }
                        if raw_input.get("wait").is_some() {
                            *waits = observe_waits(Some(raw_input));
                        }
                    }
                    WaitingReason::TaskOutput {
                        task_ids, waits, ..
                    } => {
                        let extracted = task_ids_from_raw_input(raw_input);
                        if !extracted.is_empty() {
                            *task_ids = extracted;
                        }
                        if raw_input.get("timeout_ms").is_some() {
                            *waits = timeout_waits(Some(raw_input));
                        }
                    }
                    _ => {}
                }
            }
            let status = tcu.fields.status.unwrap_or_default();
            if matches!(
                status,
                event_model::ToolCallStatus::Completed | event_model::ToolCallStatus::Failed
            ) {
                self.suppressed_tools.remove(&tc_id_str);
                self.blocking_waits.remove(&tc_id_str);
            }
            return false;
        }
        let status = tcu.fields.status.unwrap_or_default();
        let is_completed = matches!(
            status,
            event_model::ToolCallStatus::Completed | event_model::ToolCallStatus::Failed
        );
        let tc_id = tcu.tool_call_id.0.to_string();
        if !is_completed {
            let defer_as_bg = if let Some(pending) = self.pending_tools.get_mut(&tc_id) {
                let bash_output = extract_bash_output_from_value(&tcu.fields.raw_output);
                if let Some(meta) = tcu.meta {
                    pending.base.meta = Some(meta);
                }
                pending.base.update(tcu.fields);
                if pending.entry_id.is_none() && is_bg_tool(&pending.base) {
                    let desc = extract_raw_field(&pending.base, "description");
                    Some((tc_id.clone(), desc, false))
                } else if pending.entry_id.is_some() && is_bg_tool(&pending.base) {
                    let eid = pending.entry_id;
                    let has_real_command = raw_input_command(&pending.base).is_some();
                    let entry_placeholder = eid
                        .and_then(|id| scrollback.get_by_id(id))
                        .is_some_and(entry_is_execute_placeholder);
                    let drop_placeholder = entry_placeholder && !has_real_command;
                    let desc = extract_raw_field(&pending.base, "description");
                    if drop_placeholder {
                        if let Some(id) = pending.entry_id.take() {
                            scrollback.remove_entry(id);
                        }
                        Some((tc_id.clone(), desc, false))
                    } else {
                        if let Some(entry_id) = pending.entry_id {
                            let mut block =
                                tool_call_to_block(&pending.base, self.session_cwd.as_deref());
                            let mut kind_changed = false;
                            if let Some(entry) = scrollback.get_by_id_mut(entry_id) {
                                if let RenderBlock::ToolCall(new_tc) = &mut block
                                    && let Some(t) = pending.started_at
                                {
                                    new_tc.set_started_at(t);
                                }
                                kind_changed = verb_group_kind_changed(&entry.block, &block);
                                entry.block = block;
                                entry.invalidate_cache();
                            }
                            if kind_changed {
                                scrollback.mark_structurally_dirty(entry_id);
                            }
                        }
                        Some((tc_id.clone(), desc, true))
                    }
                } else {
                    let entry_id = if let Some(entry_id) = pending.entry_id {
                        let block = tool_call_to_block(&pending.base, self.session_cwd.as_deref());
                        scrollback.replace_tool_block(entry_id, block, pending.started_at);
                        entry_id
                    } else {
                        let block = tool_call_to_block(&pending.base, self.session_cwd.as_deref());
                        let id = scrollback.push_block(block);
                        scrollback.set_last_running(true);
                        pending.entry_id = Some(id);
                        id
                    };
                    if let Some(bash_output) = bash_output {
                        if let Some(delta) = &bash_output.output_delta {
                            let text = pending.utf8_decoder.decode(delta);
                            return scrollback.append_execute_output(entry_id, text);
                        }
                        let output_str = String::from_utf8_lossy(&bash_output.output);
                        return scrollback.set_execute_output(entry_id, &output_str);
                    }
                    return true;
                }
            } else {
                return false;
            };
            if let Some((deferred_id, description, keep_in_pending)) = defer_as_bg {
                tracing::debug!(
                    tool_call_id = %deferred_id,
                    keep_in_pending,
                    "Deferring is_background=true tool to bg_deferred_tools"
                );
                if !keep_in_pending {
                    self.pending_tools.remove(&deferred_id);
                }
                self.bg_deferred_tools.insert(deferred_id, description);
                return false;
            }
            unreachable!("both branches above return");
        }
        if let Some(pending) = self.pending_tools.remove(&tc_id) {
            let merged = merge_tool_call_update(pending.base, tcu);
            let mut block = tool_call_to_block(&merged, self.session_cwd.as_deref());
            // The in-place replace rebuilds the row from the tool call; fold
            // the ext-presented card back so the result confirms (or fails)
            // the SAME card instead of dropping it.
            let previous = pending
                .entry_id
                .and_then(|id| scrollback.get_by_id(id))
                .and_then(|entry| match &entry.block {
                    RenderBlock::ToolCall(ToolCallBlock::Other(other)) => other.advisory.clone(),
                    _ => None,
                });
            apply_advisory_result(&mut block, &merged, previous);
            if let Some(entry_id) = pending.entry_id {
                if scrollback.replace_tool_block(entry_id, block, pending.started_at)
                    && let Some(entry) = scrollback.get_by_id(entry_id)
                {
                    self.queue_edit_hl_if_needed(entry_id, &entry.block, is_replay);
                }
                scrollback.finish_running(entry_id);
                self.try_coalesce_edit(entry_id, scrollback, is_replay);
            } else {
                self.finish_completed_tool(tc_id, block, scrollback, is_replay);
            }
            true
        } else {
            self.orphan_updates.insert(tc_id, tcu);
            false
        }
    }
    /// Handle a user message chunk (session replay or live followup).
    ///
    /// Optimistic and ACP echoes reconcile solely by `messageId`.
    fn handle_user_message(
        &mut self,
        chunk: event_model::ContentChunk,
        meta: &NotificationMeta,
        scrollback: &mut ScrollbackState,
    ) -> bool {
        let text = extract_text_from_content(&chunk.content);
        if text.is_empty() {
            return false;
        }
        self.finish_thinking(scrollback);
        if let Some(agent_id) = self.current_agent_msg.take() {
            scrollback.finish_running(agent_id);
        }
        for (_, pending) in self.pending_tools.drain() {
            if let Some(entry_id) = pending.entry_id {
                scrollback.finish_running(entry_id);
            }
        }
        let message_id = chunk
            .meta
            .as_ref()
            .and_then(|m| m.get(user_message_chunk_meta::MESSAGE_ID))
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        if let Some(existing_id) = message_id.as_deref().and_then(|message_id| {
            (0..scrollback.len()).rev().find_map(|idx| {
                let entry = scrollback.get(idx)?;
                matches!(
                    &entry.block,
                    RenderBlock::UserPrompt(block)
                        if block.message_id.as_deref() == Some(message_id)
                )
                .then_some(entry.id)
            })
        }) {
            let prompt_index = chunk
                .meta
                .as_ref()
                .and_then(|m| m.get(user_message_chunk_meta::PROMPT_INDEX))
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            if let Some(pi) = prompt_index
                && let Some(entry) = scrollback.get_by_id_mut(existing_id)
                && let RenderBlock::UserPrompt(ref mut block) = entry.block
                && block.prompt_index.is_none()
            {
                block.prompt_index = Some(pi);
            }
            return false;
        }
        let prompt_index = chunk
            .meta
            .as_ref()
            .and_then(|m| m.get(user_message_chunk_meta::PROMPT_INDEX))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        if let Some(segments) = combined_display_texts_from_chunk(&chunk) {
            let mut last_id = None;
            for seg in &segments {
                let mut block = crate::scrollback::blocks::UserPromptBlock::new(seg.clone());
                block.message_id = message_id.clone();
                last_id = Some(scrollback.push_block(RenderBlock::UserPrompt(block)));
            }
            if let (Some(pi), Some(id)) = (prompt_index, last_id)
                && let Some(entry) = scrollback.get_by_id_mut(id)
                && let RenderBlock::UserPrompt(ref mut block) = entry.block
            {
                block.prompt_index = Some(pi);
            }
            return true;
        }
        let display_override = match &chunk.content {
            event_model::ContentBlock::Text(t) => t
                .meta
                .as_ref()
                .and_then(|m| m.get(user_prompt_meta::DISPLAY_TEXT))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            _ => None,
        };
        let skill_token_ranges = match &chunk.content {
            event_model::ContentBlock::Text(t) => t
                .meta
                .as_ref()
                .and_then(|m| m.get(user_prompt_meta::SKILL_TOKEN_RANGES))
                .map(parse_skill_token_ranges)
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        if user_message_hidden_from_scrollback(&chunk, meta, &text) {
            return false;
        }
        let delegated_from = chunk
            .meta
            .as_ref()
            .and_then(|m| m.get(user_message_chunk_meta::DELEGATED_FROM))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let delegated_agent = chunk
            .meta
            .as_ref()
            .and_then(|m| m.get(user_message_chunk_meta::DELEGATED_AGENT))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut block = if let Some(source) = delegated_from {
            crate::scrollback::blocks::UserPromptBlock::delegated(
                display_override.unwrap_or(text),
                source,
            )
            .with_delegated_agent(delegated_agent)
        } else if let Some(dt) = display_override {
            let (as_skill, as_cron) = match &chunk.content {
                event_model::ContentBlock::Text(t) => {
                    let m = t.meta.as_ref();
                    let skill = m
                        .and_then(|m| m.get(user_prompt_meta::DISPLAY_AS_SKILL))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let cron = m
                        .and_then(|m| m.get(user_prompt_meta::DISPLAY_AS_CRON))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    (skill, cron)
                }
                _ => (false, false),
            };
            if as_cron {
                crate::scrollback::blocks::UserPromptBlock::cron(dt)
            } else if as_skill {
                crate::scrollback::blocks::UserPromptBlock::skill(dt)
            } else {
                crate::scrollback::blocks::UserPromptBlock::new(dt)
            }
        } else if !skill_token_ranges.is_empty() {
            crate::scrollback::blocks::UserPromptBlock::with_skill_tokens(text, skill_token_ranges)
        } else {
            crate::scrollback::blocks::UserPromptBlock::new(text)
        };
        block.message_id = message_id;
        block.prompt_index = prompt_index;
        let entry_id = scrollback.push_block(RenderBlock::UserPrompt(block));
        let ts_ms = meta.turn_start_ms.or(meta.agent_timestamp_ms);
        if let Some(ms) = ts_ms
            && let Some(entry) = scrollback.get_by_id_mut(entry_id)
        {
            entry.created_at = Some(utc_ms_to_local(ms));
        }
        true
    }
}
/// Per-prompt display strings from combine ([`user_prompt_meta::COMBINED_DISPLAY_TEXTS`]).
fn combined_display_texts_from_chunk(chunk: &event_model::ContentChunk) -> Option<Vec<String>> {
    let event_model::ContentBlock::Text(t) = &chunk.content else {
        return None;
    };
    let arr = t
        .meta
        .as_ref()?
        .get(user_prompt_meta::COMBINED_DISPLAY_TEXTS)?
        .as_array()?;
    let segs: Vec<String> = arr
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .filter(|s| !s.is_empty())
        .collect();
    (segs.len() >= 2).then_some(segs)
}
/// Parse `skillTokenRanges` content-block meta (`[[start, end], …]`) into
/// byte ranges. Malformed entries are skipped; bounds/boundary validation
/// happens in `UserPromptBlock::with_skill_tokens`.
fn parse_skill_token_ranges(v: &serde_json::Value) -> Vec<std::ops::Range<usize>> {
    v.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|pair| {
                    let pair = pair.as_array()?;
                    let start = pair.first()?.as_u64()? as usize;
                    let end = pair.get(1)?.as_u64()? as usize;
                    Some(start..end)
                })
                .collect()
        })
        .unwrap_or_default()
}
/// Whether a `UserMessageChunk` must stay out of scrollback.
///
/// Type-driven (preferred):
/// 1. `ContentChunk._meta.hideFromScrollback` stamped by the shell from
///    [`PromptOrigin::hide_user_echo_from_scrollback`]
/// Prompt ids and message text are deliberately not consulted: both are
/// identities/content, not lifecycle protocols.
fn user_message_hidden_from_scrollback(
    chunk: &event_model::ContentChunk,
    _meta: &NotificationMeta,
    _text: &str,
) -> bool {
    chunk
        .meta
        .as_ref()
        .and_then(|m| m.get(user_message_chunk_meta::HIDE_FROM_SCROLLBACK))
        .and_then(|v| v.as_bool())
        == Some(true)
}
/// Merge ToolCallUpdate fields with the base ToolCall.
/// Update fields take precedence when present.
fn merge_tool_call_update(base: event_model::ToolCall, update: event_model::ToolCallUpdate) -> event_model::ToolCall {
    event_model::ToolCall::new(
        update.tool_call_id,
        update.fields.title.unwrap_or(base.title),
    )
    .kind(update.fields.kind.unwrap_or(base.kind))
    .status(update.fields.status.unwrap_or(base.status))
    .content(update.fields.content.unwrap_or(base.content))
    .raw_input(update.fields.raw_input.or(base.raw_input))
    .raw_output(update.fields.raw_output.or(base.raw_output))
    .locations(update.fields.locations.unwrap_or(base.locations))
    .meta(update.meta.or(base.meta))
}
/// Peeled display form when a redundant leading `cd <cwd>` was stripped, else None.
fn peeled_if_changed(command: &str, session_cwd: Option<&Path>) -> Option<String> {
    let cwd = session_cwd?;
    let stripped = strip_redundant_session_cd(command, cwd);
    (stripped.as_ref() != command).then(|| stripped.into_owned())
}
/// True when `s` is an ACP/function tool id rather than a shell command.
///
/// Eager ToolCall messages often set `title` to the function name
/// (`run_terminal_command`) before `raw_input.command` arrives — using that as
/// the execute header flashes the internal tool name in the TUI.
fn is_execute_tool_function_name(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "run_terminal_command"
            | "run_terminal_cmd"
            | "bash"
            | "shell"
            | "execute"
            | "run_command"
            | "terminal"
    )
}
/// Eager execute-related placeholder that should not be shown to the user.
///
/// Only **empty** execute commands count as placeholders. A real shell
/// invocation of `bash` / `shell` / etc. must not be dropped on late
/// `is_background` (would lose demotion + stdout). Other blocks still
/// matching the tool function name are placeholders.
fn entry_is_execute_placeholder(entry: &crate::scrollback::entry::ScrollbackEntry) -> bool {
    match &entry.block {
        RenderBlock::ToolCall(ToolCallBlock::Execute(ex)) => ex.command.trim().is_empty(),
        RenderBlock::ToolCall(ToolCallBlock::Other(o)) => is_execute_tool_function_name(&o.name),
        _ => false,
    }
}
/// Non-empty `raw_input.command` if present (empty / whitespace treated as missing).
fn raw_input_command(tc: &event_model::ToolCall) -> Option<String> {
    extract_raw_field(tc, "command").and_then(|c| {
        let t = c.trim();
        if t.is_empty() { None } else { Some(c) }
    })
}
/// Resolve the shell command for an execute tool call.
///
/// Prefer `raw_input.command`. Do **not** fall back to a title that is only the
/// tool function name (that produces the "Run run_terminal_command" flash).
fn execute_command_from_tool_call(tc: &event_model::ToolCall) -> String {
    if let Some(cmd) = raw_input_command(tc) {
        return cmd;
    }
    if !tc.title.is_empty() && !is_execute_tool_function_name(&tc.title) {
        return tc.title.clone();
    }
    String::new()
}

/// Communication tools use `ToolKind::Other`, but their typed input/output
/// carries enough structure to make a useful, stable row. Keep this decoder
/// private to the tracker so ordinary tools continue to use their existing
/// title/content paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommunicationTool {
    ConversationAsk,
    ConversationSend,
    ConversationConsulted,
    AskSession,
    GetInquiry,
}

#[derive(Debug, Clone)]
struct CommunicationInput {
    tool: CommunicationTool,
    target_id: Option<String>,
    target_label: Option<String>,
    body: Option<String>,
    auto_wake: Option<bool>,
}

#[derive(Debug, Default, Clone)]
struct CommunicationResult {
    status: Option<String>,
    phase: Option<String>,
    answer: Option<String>,
    error: Option<String>,
    target_task_name: Option<String>,
    target_session_id: Option<String>,
    receipt_id: Option<String>,
    woke: Option<bool>,
}

fn canonical_tool_name(tc: &event_model::ToolCall) -> Option<&str> {
    tc.meta
        .as_ref()
        .and_then(|meta| meta.get("grow/tool"))
        .and_then(|value| value.get("name"))
        .and_then(serde_json::Value::as_str)
}

fn canonical_tool_kind(tc: &event_model::ToolCall) -> Option<&str> {
    tc.meta
        .as_ref()
        .and_then(|meta| meta.get("grow/tool"))
        .and_then(|value| value.get("kind"))
        .and_then(serde_json::Value::as_str)
}

fn tool_target_label(tc: &event_model::ToolCall) -> Option<String> {
    tc.meta
        .as_ref()
        .and_then(|meta| meta.get("grow/tool"))
        .and_then(|value| value.get("targetLabel"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn tool_lifecycle(tc: &event_model::ToolCall) -> Option<&str> {
    tc.meta
        .as_ref()
        .and_then(|meta| meta.get("grow/tool"))
        .and_then(|value| value.get("lifecycle"))
        .and_then(serde_json::Value::as_str)
}

fn async_react_status_label(tc: &event_model::ToolCall) -> Option<&'static str> {
    match tool_lifecycle(tc) {
        Some("queued") => Some("Queued"),
        Some("awaiting_approval") => Some("Awaiting approval"),
        Some("backgrounded") => Some("Backgrounded"),
        Some("cancelled") => Some("Cancelled"),
        _ => None,
    }
}

fn effective_tool_name(tc: &event_model::ToolCall) -> &str {
    canonical_tool_name(tc).unwrap_or(tc.title.as_str())
}

fn format_conversation_target(
    target_label: Option<&str>,
    target_id: Option<&str>,
) -> String {
    if let Some(label) = target_label.map(str::trim).filter(|s| !s.is_empty()) {
        return label.to_owned();
    }
    match target_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some("main") => "main".to_owned(),
        Some(id) => id.to_owned(),
        None => "conversation".to_owned(),
    }
}

/// Concise spinner activity label for active Solaris SDK / host system tools
/// that render in scrollback (never shows raw `Running: conversation_ask`).
fn system_tool_activity_description(tc: &event_model::ToolCall) -> Option<String> {
    let label = tool_target_label(tc);
    match effective_tool_name(tc) {
        "conversation_ask" => {
            let target_id = extract_raw_field(tc, "targetId");
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            Some(clamp_activity_subject(&format!("Asking {target}")))
        }
        "conversation_send" => {
            let target_id = extract_raw_field(tc, "targetId");
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            Some(clamp_activity_subject(&format!("Sending to {target}")))
        }
        "conversation_cancel" => {
            let target_id = extract_raw_field(tc, "targetId");
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            Some(clamp_activity_subject(&format!("Cancelling {target}")))
        }
        "conversation_terminate" => {
            let target_id = extract_raw_field(tc, "targetId");
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            Some(clamp_activity_subject(&format!("Terminating {target}")))
        }
        "conversation_configure" => {
            let target_id = extract_raw_field(tc, "targetId");
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            Some(clamp_activity_subject(&format!("Configuring {target}")))
        }
        "conversation_delegate" => {
            let target_id = extract_raw_field(tc, "targetId");
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            Some(clamp_activity_subject(&format!("Delegating to {target}")))
        }
        "worktree_land" => {
            let action = extract_raw_field(tc, "action").unwrap_or_else(|| "land".to_owned());
            let target_id = extract_raw_field(tc, "conversation_id");
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            Some(clamp_activity_subject(&format!("Worktree {action} ({target})")))
        }
        "load_skill" => {
            let id = extract_raw_field(tc, "id").or_else(|| extract_raw_field(tc, "name"));
            Some(match id {
                Some(name) => clamp_activity_subject(&format!("Loading skill {name}")),
                None => "Loading skill".to_owned(),
            })
        }
        "search_skills" => Some("Searching skills".to_owned()),
        "recall_context" => Some(
            grow_runtime::project_recall_context(tc.raw_input.as_ref(), tc.raw_output.as_ref())
                .activity_label,
        ),
        "read_artifact" => Some("Reading artifact".to_owned()),
        "search_tools" | "search_tool" => {
            Some(IntegrationSearchToolCallBlock::activity(tc.raw_input.as_ref()).to_owned())
        }
        "ask_user" => Some("Waiting for answer".to_owned()),
        "lsp" => {
            let op = extract_raw_field(tc, "operation");
            Some(match op {
                Some(op) => clamp_activity_subject(&format!("LSP {op}")),
                None => "Running LSP".to_owned(),
            })
        }
        "plan_control" => {
            let action = extract_raw_field(tc, "action");
            Some(match action.as_deref() {
                Some("submit") => "Submitting plan".to_owned(),
                Some("amend") => "Amending plan".to_owned(),
                Some("complete") => "Completing plan".to_owned(),
                Some("cancel") => "Cancelling plan".to_owned(),
                _ => "Updating plan".to_owned(),
            })
        }
        "create_goal" => Some("Creating goal".to_owned()),
        "get_goal" => Some("Checking goal".to_owned()),
        "monitor" => {
            let desc = extract_raw_field(tc, "description");
            Some(match desc {
                Some(d) => clamp_activity_subject(&format!("Monitoring {d}")),
                None => "Starting monitor".to_owned(),
            })
        }
        "list_active_sessions" => Some("Listing active sessions".to_owned()),
        "submit_turn_output" => Some("Submitting output".to_owned()),
        _ => None,
    }
}

fn communication_tool(tc: &event_model::ToolCall) -> Option<CommunicationTool> {
    match extract_variant(tc) {
        Some("AskSession") => return Some(CommunicationTool::AskSession),
        Some("GetInquiry") => return Some(CommunicationTool::GetInquiry),
        _ => {}
    }
    match effective_tool_name(tc) {
        "conversation_ask" => Some(CommunicationTool::ConversationAsk),
        "conversation_send" => Some(CommunicationTool::ConversationSend),
        "conversation_consulted" => Some(CommunicationTool::ConversationConsulted),
        "ask_session" => Some(CommunicationTool::AskSession),
        "get_inquiry" => Some(CommunicationTool::GetInquiry),
        _ => None,
    }
}

fn communication_input(tc: &event_model::ToolCall, tool: CommunicationTool) -> CommunicationInput {
    let target_id = match tool {
        CommunicationTool::ConversationAsk | CommunicationTool::ConversationSend => {
            extract_raw_field(tc, "targetId")
        }
        CommunicationTool::ConversationConsulted => extract_raw_field(tc, "fromConversationId"),
        CommunicationTool::AskSession => extract_raw_field(tc, "target_session_id"),
        CommunicationTool::GetInquiry => extract_raw_field(tc, "inquiry_id"),
    };
    let body = match tool {
        CommunicationTool::ConversationSend => extract_raw_field(tc, "content"),
        CommunicationTool::ConversationAsk
        | CommunicationTool::ConversationConsulted
        | CommunicationTool::AskSession => extract_raw_field(tc, "question"),
        CommunicationTool::GetInquiry => None,
    };
    let auto_wake = (tool == CommunicationTool::ConversationSend)
        .then(|| {
            tc.raw_input
                .as_ref()
                .and_then(|v| v.get("autoWake"))
                .and_then(serde_json::Value::as_bool)
        })
        .flatten();
    CommunicationInput {
        tool,
        target_id,
        target_label: tool_target_label(tc),
        body,
        auto_wake,
    }
}

fn json_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Object(object) => object
            .get("message")
            .and_then(json_text)
            .or_else(|| object.get("error").and_then(json_text))
            .or_else(|| serde_json::to_string(value).ok()),
        _ => serde_json::to_string(value).ok(),
    }
}

fn communication_result(tc: &event_model::ToolCall) -> CommunicationResult {
    let Some(raw) = tc.raw_output.as_ref() else {
        return CommunicationResult {
            error: (tc.status == event_model::ToolCallStatus::Failed && !content_text(tc).is_empty())
                .then(|| content_text(tc)),
            ..Default::default()
        };
    };
    let Some(object) = raw.as_object() else {
        if tc.status == event_model::ToolCallStatus::Failed {
            return CommunicationResult {
                error: json_text(raw),
                ..Default::default()
            };
        }
        return CommunicationResult {
            answer: json_text(raw),
            ..Default::default()
        };
    };
    let mut result = CommunicationResult {
        status: object
            .get("status")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        phase: object
            .get("phase")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        answer: object.get("answer").and_then(json_text),
        // Rendering uses typed status/code; legacy prose stays display-only.
        error: object.get("error").and_then(|error| {
            if error.is_null() {
                None
            } else {
                object
                    .get("message")
                    .and_then(json_text)
                    .or_else(|| json_text(error))
            }
        }),
        target_task_name: object
            .get("subagent_task_name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        target_session_id: object
            .get("target_session_id")
            .or_else(|| object.get("targetId"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        receipt_id: object
            .get("receipt_id")
            .or_else(|| object.get("messageId"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        woke: object.get("woke").and_then(serde_json::Value::as_bool),
    };
    // get_inquiry wraps the business result in `outcome`; the lookup itself
    // can succeed while that remembered inquiry failed.
    if let Some(outcome) = object.get("outcome").and_then(serde_json::Value::as_object) {
        let status = result.status.take();
        let answer = result.answer.take();
        let error = result.error.take();
        result.status = outcome
            .get("status")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .or(status);
        result.answer = outcome.get("answer").and_then(json_text).or(answer);
        result.error = outcome.get("error").and_then(json_text).or(error);
    }
    result
}

fn title_target(input: &CommunicationInput, result: &CommunicationResult) -> String {
    match input.tool {
        CommunicationTool::ConversationAsk
        | CommunicationTool::ConversationSend
        | CommunicationTool::ConversationConsulted => format_conversation_target(
            input.target_label.as_deref(),
            input
                .target_id
                .as_deref()
                .or(result.target_session_id.as_deref()),
        ),
        CommunicationTool::AskSession => format!(
            "session {}",
            input
                .target_id
                .as_deref()
                .or(result.target_session_id.as_deref())
                .unwrap_or("unknown")
        ),
        CommunicationTool::GetInquiry => format!(
            "inquiry {}",
            input.target_id.as_deref().unwrap_or("unknown")
        ),
    }
}

fn communication_title(input: &CommunicationInput, target: &str) -> String {
    match input.tool {
        CommunicationTool::ConversationAsk => format!("Ask conversation → {target}"),
        CommunicationTool::ConversationSend => format!("Send to conversation → {target}"),
        CommunicationTool::ConversationConsulted => format!("Consulted by {target}"),
        CommunicationTool::AskSession => format!("ask_session → {target}"),
        CommunicationTool::GetInquiry => format!("get_inquiry → {target}"),
    }
}

fn communication_status(
    tc: &event_model::ToolCall,
    input: &CommunicationInput,
    result: &CommunicationResult,
) -> String {
    let pending = matches!(
        tc.status,
        event_model::ToolCallStatus::Pending | event_model::ToolCallStatus::InProgress
    );
    let status = result
        .status
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match input.tool {
        CommunicationTool::ConversationSend => {
            if pending {
                "Sending".to_owned()
            } else if tc.status == event_model::ToolCallStatus::Failed {
                "Failed".to_owned()
            } else if status == "queued" {
                if result.woke == Some(true) {
                    "Delivered".to_owned()
                } else {
                    "Queued".to_owned()
                }
            } else {
                "Sent".to_owned()
            }
        }
        CommunicationTool::ConversationConsulted => {
            if pending {
                "Answering".to_owned()
            } else if tc.status == event_model::ToolCallStatus::Failed {
                "Failed".to_owned()
            } else {
                "Answered".to_owned()
            }
        }
        CommunicationTool::GetInquiry => {
            if pending {
                "Looking up inquiry".to_owned()
            } else if let Some(status) = result.status.as_deref().filter(|s| !s.is_empty()) {
                format!("Lookup complete · inquiry {}", inquiry_status_label(status))
            } else if let Some(phase) = result.phase.as_deref().filter(|s| !s.is_empty()) {
                format!("Lookup complete · {}", inquiry_phase_label(phase))
            } else if tc.status == event_model::ToolCallStatus::Failed {
                "Inquiry lookup failed".to_owned()
            } else {
                "Lookup complete".to_owned()
            }
        }
        CommunicationTool::ConversationAsk | CommunicationTool::AskSession => {
            if pending {
                "Asking".to_owned()
            } else if let Some(status) = result.status.as_deref().filter(|s| !s.is_empty()) {
                inquiry_status_label(status)
            } else if tc.status == event_model::ToolCallStatus::Failed {
                "Failed".to_owned()
            } else {
                "Answered".to_owned()
            }
        }
    }
}

fn inquiry_phase_label(phase: &str) -> String {
    match phase.to_ascii_lowercase().as_str() {
        "discovering" => "Discovering".to_owned(),
        "receiving" => "Receiving".to_owned(),
        "awaiting_approval" => "Waiting for approval".to_owned(),
        "queued" => "Queued".to_owned(),
        "running" => "Running".to_owned(),
        "reconnecting" => "Reconnecting".to_owned(),
        "finished" => "Finished".to_owned(),
        other => other.to_owned(),
    }
}

fn inquiry_status_label(status: &str) -> String {
    match status.to_ascii_lowercase().as_str() {
        "answered" => "Answered".to_owned(),
        "rejected" => "Rejected".to_owned(),
        "cancelled" | "canceled" => "Cancelled".to_owned(),
        "unavailable" => "Unavailable".to_owned(),
        "timed_out" | "timeout" => "Timed out".to_owned(),
        "failed" => "Failed".to_owned(),
        "queued" => "Queued".to_owned(),
        "approval" | "awaiting_approval" => "Waiting for approval".to_owned(),
        "running" => "Answering".to_owned(),
        other => other.to_owned(),
    }
}

fn communication_details(
    tc: &event_model::ToolCall,
    input: &CommunicationInput,
    result: &CommunicationResult,
    status: &str,
) -> String {
    let target = title_target(input, result);
    let mut lines = vec![format!("Target: {target}"), format!("Status: {status}")];
    if let Some(target_id) = &input.target_id {
        lines.push(format!("Target ID: {target_id}"));
    }
    if let Some(auto_wake) = input.auto_wake {
        lines.push(format!("Auto wake: {auto_wake}"));
    }
    if let Some(body) = &input.body {
        lines.push(format!(
            "{}: {body}",
            if input.tool == CommunicationTool::ConversationSend {
                "Message"
            } else {
                "Question"
            }
        ));
    }
    if let Some(name) = &result.target_task_name {
        lines.push(format!("Target conversation: {name}"));
    }
    if let Some(id) = &result.target_session_id {
        lines.push(format!("Target conversation ID: {id}"));
    }
    if let Some(phase) = &result.phase {
        lines.push(format!("Phase: {phase}"));
    }
    if let Some(answer) = &result.answer {
        lines.push(format!("Answer: {answer}"));
    }
    if let Some(error) = &result.error {
        lines.push(format!("Error: {error}"));
    }
    if let Some(raw) = &tc.raw_output
        && let Ok(raw) = serde_json::to_string_pretty(raw)
    {
        lines.push(format!("Result: {raw}"));
    } else if !content_text(tc).is_empty() {
        lines.push(format!("Result: {}", content_text(tc)));
    }
    lines.join("\n")
}

fn communication_tool_call_to_block(tc: &event_model::ToolCall) -> Option<OtherToolCallBlock> {
    let tool = communication_tool(tc)?;
    let input = communication_input(tc, tool);
    let result = communication_result(tc);
    let target = title_target(&input, &result);
    let status = communication_status(tc, &input, &result);
    let title = communication_title(&input, &target);
    let details = communication_details(tc, &input, &result, &status);
    let mut block = OtherToolCallBlock::new(title, status.clone());
    if matches!(
        tool,
        CommunicationTool::ConversationAsk
            | CommunicationTool::ConversationSend
            | CommunicationTool::ConversationConsulted
    ) {
        block = block.with_system_action();
        if let Some(ref target_id) = input.target_id {
            block = block.with_target_conversation_id(target_id.clone());
        }
    }
    let mut body = CommunicationBody::new();
    if let Some(text) = &input.body {
        body.push(
            if tool == CommunicationTool::ConversationSend {
                CommunicationSectionKind::Message
            } else {
                CommunicationSectionKind::Question
            },
            text.clone(),
        );
    }
    if let Some(answer) = &result.answer {
        body.push(CommunicationSectionKind::Answer, answer.clone());
    }
    let communication_error = result.error.clone().or_else(|| {
        (tc.status == event_model::ToolCallStatus::Failed)
            .then(|| content_text(tc))
            .filter(|error| !error.is_empty())
    });
    if let Some(error) = communication_error {
        body.push(CommunicationSectionKind::Error, error);
    }
    if !body.is_empty() {
        block = block.with_communication_body(body);
    } else if let Some(text) = &input.body {
        block = block.with_communication_preview(text.clone());
    }
    let data = serde_json::json!({
        "input": tc.raw_input.clone(),
        "output": tc.raw_output.clone(),
        "receipt_id": result.receipt_id.clone(),
        "status": result.status.clone(),
        "error": result.error.clone(),
    });
    block = block.with_communication_data(
        serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string()),
    );
    block.set_output_text(details);
    if tc.status == event_model::ToolCallStatus::Failed {
        block.error = Some(result.error.unwrap_or_else(|| content_text(tc)));
        if block.error.as_deref().is_some_and(str::is_empty) {
            block.error = Some("Communication failed".to_owned());
        }
    }
    Some(block)
}

/// Project Solaris SDK and Grow host system-control primitives into visually
/// distinct system-action rows (`accent_system`, excluded from ordinary tool
/// verb groups) instead of raw snake_case generic `Other` tool blocks.
fn system_control_tool_call_to_block(tc: &event_model::ToolCall) -> Option<OtherToolCallBlock> {
    let pending = matches!(
        tc.status,
        event_model::ToolCallStatus::Pending | event_model::ToolCallStatus::InProgress
    );
    let failed = tc.status == event_model::ToolCallStatus::Failed;
    let cancelled = failed && tool_lifecycle(tc) == Some("cancelled");
    let label = tool_target_label(tc);
    let tool_name = effective_tool_name(tc);
    let (title, summary, is_system_action, target_cid) = match tool_name {
        "conversation_cancel" => {
            let target_id = extract_raw_field(tc, "targetId")
                .or_else(|| extract_raw_field(tc, "conversationId"));
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            let status = if pending {
                async_react_status_label(tc).unwrap_or("Cancelling")
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else {
                "Cancelled"
            };
            (
                format!("Cancel conversation → {target}"),
                status.to_owned(),
                true,
                target_id,
            )
        }
        "conversation_terminate" => {
            let target_id = extract_raw_field(tc, "targetId")
                .or_else(|| extract_raw_field(tc, "conversationId"));
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            let status = if pending {
                async_react_status_label(tc).unwrap_or("Terminating")
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else {
                "Terminated"
            };
            (
                format!("Terminate conversation → {target}"),
                status.to_owned(),
                true,
                target_id,
            )
        }
        "conversation_configure" => {
            let target_id = extract_raw_field(tc, "targetId")
                .or_else(|| extract_raw_field(tc, "conversationId"));
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            let mut details = Vec::new();
            if let Some(model) = extract_raw_field(tc, "model") {
                details.push(model);
            }
            match tc.raw_input.as_ref().and_then(|v| v.get("effort")) {
                Some(serde_json::Value::Null) => details.push("effort: off".to_owned()),
                Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
                    details.push(format!("effort: {}", s.trim()));
                }
                _ => {}
            }
            let applied = tc
                .raw_output
                .as_ref()
                .and_then(|v| v.get("applied"))
                .and_then(serde_json::Value::as_str);
            let status = if pending {
                async_react_status_label(tc).unwrap_or("Configuring")
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else if applied == Some("queued") {
                "Queued (next boundary)"
            } else {
                "Applied"
            };
            let summary = if details.is_empty() {
                status.to_owned()
            } else {
                format!("{status} · {}", details.join(" · "))
            };
            (
                format!("Configure conversation → {target}"),
                summary,
                true,
                target_id,
            )
        }
        "conversation_delegate" => {
            let target_id = extract_raw_field(tc, "targetId")
                .or_else(|| extract_raw_field(tc, "conversationId"));
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            let out_status = tc
                .raw_output
                .as_ref()
                .and_then(|v| v.get("status"))
                .and_then(serde_json::Value::as_str);
            let status = if pending {
                async_react_status_label(tc).unwrap_or("Delegating")
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else if out_status == Some("queued") {
                "Queued"
            } else {
                "Running"
            };
            (
                format!("Delegate to conversation → {target}"),
                status.to_owned(),
                true,
                target_id,
            )
        }
        "worktree_land" => {
            let action = extract_raw_field(tc, "action").unwrap_or_else(|| "land".to_owned());
            let target_id = extract_raw_field(tc, "conversation_id");
            let target = format_conversation_target(label.as_deref(), target_id.as_deref());
            let status = if pending {
                async_react_status_label(tc).unwrap_or("Running")
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else {
                "Done"
            };
            (
                format!("Worktree {action} → {target}"),
                status.to_owned(),
                true,
                target_id,
            )
        }
        "search_skills" => {
            let query = discovery_scope(tc, "prefix");
            let title = if query.is_empty() {
                "Search skills".to_owned()
            } else {
                format!("Search skills: {}", clamp_activity_subject(&query))
            };
            let status = if pending {
                "Searching".to_owned()
            } else if failed {
                "Failed".to_owned()
            } else if let Some((count, total)) = tc
                .raw_output
                .as_ref()
                .and_then(grow_runtime::events::skill_search_counts)
            {
                crate::scrollback::blocks::tool::search_count(count, total)
            } else {
                "Results unavailable".to_owned()
            };
            (title, status, true, None)
        }
        "recall_context" => {
            let proj =
                grow_runtime::project_recall_context(tc.raw_input.as_ref(), tc.raw_output.as_ref());
            let title = match proj.subject {
                Some(ref subj) if !subj.is_empty() => {
                    format!("Recall context{}{}", proj.separator, clamp_activity_subject(subj))
                }
                _ => "Recall context".to_owned(),
            };
            let status = if pending {
                if let Some(cue) = async_react_status_label(tc) {
                    cue.to_owned()
                } else {
                    proj.pending_status
                }
            } else if cancelled {
                "Cancelled".to_owned()
            } else if failed {
                "Failed".to_owned()
            } else {
                proj.completed_status
            };
            (title, status, true, None)
        }
        "read_artifact" => {
            let format_bytes = |n: u64| -> String {
                if n >= 1024 * 1024 {
                    format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
                } else if n >= 1024 {
                    format!("{:.1} KB", n as f64 / 1024.0)
                } else {
                    format!("{n} B")
                }
            };
            let source = tc
                .raw_output
                .as_ref()
                .and_then(|v| v.get("artifactSource").and_then(|s| s.as_str()))
                .or_else(|| {
                    tc.raw_input
                        .as_ref()
                        .and_then(|v| v.get("artifactSource").and_then(|s| s.as_str()))
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let reference = extract_raw_field(tc, "artifactRef")
                .or_else(|| extract_raw_field(tc, "id"))
                .or_else(|| extract_raw_field(tc, "ref"))
                .or_else(|| {
                    tc.raw_output
                        .as_ref()
                        .and_then(|v| v.get("artifactRef").and_then(|s| s.as_str()))
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            let short_ref = if reference.chars().count() > 14 {
                let prefix: String = reference.chars().take(12).collect();
                format!("{prefix}…")
            } else {
                reference
            };
            let label = source.unwrap_or(short_ref);
            let title = if label.is_empty() {
                "Read artifact".to_owned()
            } else {
                format!("Read artifact · {}", clamp_activity_subject(&label))
            };
            let input_offset = tc
                .raw_input
                .as_ref()
                .and_then(|v| v.get("offset").and_then(|n| n.as_u64()));
            let next_offset = tc
                .raw_output
                .as_ref()
                .and_then(|v| v.get("nextOffset").and_then(|n| n.as_u64()));
            let total_bytes = tc
                .raw_output
                .as_ref()
                .and_then(|v| v.get("totalBytes").and_then(|n| n.as_u64()));
            let done = tc
                .raw_output
                .as_ref()
                .and_then(|v| v.get("done").and_then(|b| b.as_bool()));
            let slice_len = tc
                .raw_output
                .as_ref()
                .and_then(|v| v.get("text").and_then(|s| s.as_str()))
                .map(|s| s.len() as u64);
            let status = if pending {
                if let Some(cue) = async_react_status_label(tc) {
                    cue.to_owned()
                } else {
                    match input_offset {
                        Some(off) if off > 0 => format!("Reading from {}", format_bytes(off)),
                        _ => "Reading".to_owned(),
                    }
                }
            } else if cancelled {
                "Cancelled".to_owned()
            } else if failed {
                "Failed".to_owned()
            } else {
                let start = input_offset.unwrap_or_else(|| {
                    next_offset
                        .zip(slice_len)
                        .map(|(n, len)| n.saturating_sub(len))
                        .unwrap_or(0)
                });
                match (next_offset, total_bytes, done) {
                    (Some(next), Some(total), Some(true)) => {
                        if start > 0 {
                            format!("{}–{} · done", format_bytes(start), format_bytes(next.min(total)))
                        } else {
                            format!("{} · done", format_bytes(total))
                        }
                    }
                    (Some(next), Some(total), _) => {
                        format!("{}–{} / {}", format_bytes(start), format_bytes(next), format_bytes(total))
                    }
                    (Some(next), None, Some(true)) => format!("{} · done", format_bytes(next)),
                    (Some(next), None, _) => format!("{}–{}", format_bytes(start), format_bytes(next)),
                    (None, Some(total), Some(true)) => format!("{} · done", format_bytes(total)),
                    _ => String::new(),
                }
            };
            (title, status, false, None)
        }
        "ask_user" => {
            let question = extract_raw_field(tc, "question")
                .or_else(|| {
                    tc.raw_input
                        .as_ref()?
                        .get("questions")?
                        .as_array()?
                        .first()?
                        .get("question")?
                        .as_str()
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            let title = if question.is_empty() {
                "Ask user".to_owned()
            } else {
                format!("Ask user: {}", clamp_activity_subject(&question))
            };
            let status = if pending {
                "Waiting"
            } else if failed {
                "Failed"
            } else {
                ""
            };
            (title, status.to_owned(), true, None)
        }
        "plan_control" => {
            let action = extract_raw_field(tc, "action").unwrap_or_else(|| "control".to_owned());
            let title = format!("Plan: {action}");
            let status = if pending {
                async_react_status_label(tc).unwrap_or(match action.as_str() {
                    "submit" | "amend" => "Awaiting approval",
                    _ => "Running",
                })
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else {
                "Done"
            };
            (title, status.to_owned(), true, None)
        }
        "create_goal" => {
            let subject = extract_raw_field(tc, "title")
                .or_else(|| extract_raw_field(tc, "goal"))
                .or_else(|| extract_raw_field(tc, "description"))
                .unwrap_or_default();
            let title = if subject.is_empty() {
                "Create goal".to_owned()
            } else {
                format!("Create goal: {}", clamp_activity_subject(&subject))
            };
            let status = if pending {
                "Creating"
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else {
                "Created"
            };
            (title, status.to_owned(), true, None)
        }
        "get_goal" => {
            let status = if pending {
                "Reading"
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else {
                ""
            };
            ("Get goal".to_owned(), status.to_owned(), true, None)
        }
        "monitor" => {
            let subject = extract_raw_field(tc, "description")
                .or_else(|| extract_raw_field(tc, "command"))
                .unwrap_or_default();
            let title = if subject.is_empty() {
                "Monitor".to_owned()
            } else {
                format!("Monitor: {}", clamp_activity_subject(&subject))
            };
            let persistent = tc
                .raw_input
                .as_ref()
                .and_then(|v| v.get("persistent"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let status = if pending {
                "Starting"
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else if persistent {
                "Persistent"
            } else {
                "Started"
            };
            (title, status.to_owned(), true, None)
        }
        "list_active_sessions" => {
            let status = if pending {
                "Listing"
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else {
                ""
            };
            ("List active sessions".to_owned(), status.to_owned(), true, None)
        }
        "submit_turn_output" => {
            let status = if pending {
                "Submitting"
            } else if cancelled {
                "Cancelled"
            } else if failed {
                "Failed"
            } else {
                "Submitted"
            };
            ("Submit output".to_owned(), status.to_owned(), true, None)
        }
        _ => return None,
    };

    let mut block = OtherToolCallBlock::new(title, summary).with_input_args(
        crate::scrollback::blocks::tool::structured::extract_structured_args(
            tc.raw_input.as_ref(),
            &[],
        ),
    );
    if is_system_action {
        block = block.with_system_action();
    }
    if let Some(cid) = target_cid {
        block = block.with_target_conversation_id(cid);
    }
    let artifact_slice_text = if tool_name == "read_artifact" {
        tc.raw_output
            .as_ref()
            .and_then(|v| v.get("text").and_then(|s| s.as_str()))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    } else if tool_name == "recall_context" {
        grow_runtime::project_recall_context(tc.raw_input.as_ref(), tc.raw_output.as_ref())
            .slice_text
    } else {
        None
    };
    let ct = content_text(tc);
    if failed {
        if cancelled {
            if !ct.is_empty() {
                block.set_output_text(ct);
            }
            block.error = Some("Cancelled".to_owned());
        } else {
            let structured_err = tc
                .raw_output
                .as_ref()
                .and_then(|v| {
                    v.as_object()
                        .and_then(|obj| {
                            obj.get("error")
                                .filter(|e| !e.is_null())
                                .and_then(json_text)
                        })
                        .or_else(|| (!v.is_object()).then(|| json_text(v)).flatten())
                })
                .filter(|s| !s.trim().is_empty());
            block.error = Some(structured_err.unwrap_or_else(|| {
                if ct.is_empty() {
                    "Failed".to_owned()
                } else {
                    ct
                }
            }));
        }
    } else if let Some(slice_text) = artifact_slice_text {
        block.set_output_text(slice_text);
    } else if !ct.is_empty() {
        block.set_output_text(ct);
    } else if let Some(extracted) = extract_use_tool_output(&tc.raw_output) {
        block.set_output_text(extracted);
    }
    Some(block)
}

/// Convert an ACP ToolCall to a RenderBlock.
///
/// Parses `tool_call.kind` to create the appropriate block type,
/// extracting fields from `raw_input` JSON when available. `session_cwd` sets
/// execute `header_display` when a leading `cd <cwd>` is redundant.
/// Fold an `ask_user_question` terminal result into the advisory card.
///
/// A successful result's structured `advisory` payload confirms the
/// presentation and restores the card on replay (no ext request is
/// replayed); a failure keeps any previously presented card as
/// unconfirmed/failed. Never marks a user answer. `previous` is the card
/// presented by the ext handler before the result landed.
fn apply_advisory_result(
    block: &mut RenderBlock,
    tc: &event_model::ToolCall,
    previous: Option<crate::scrollback::blocks::tool::AdvisoryCard>,
) {
    use crate::scrollback::blocks::tool::{AdvisoryCard, AdvisoryCardStatus, AdvisoryReplyStatus};
    let RenderBlock::ToolCall(ToolCallBlock::Other(other)) = block else {
        return;
    };
    // No name guard: result-built rows carry the ACP title ("ask user"),
    // not the tool name. The precise discriminators are the typed advisory
    // payload (only ask outputs produce it) and a previously presented card
    // (only ask rows carry one) — both leave unrelated tools untouched.
    let success = !matches!(tc.status, event_model::ToolCallStatus::Failed);
    // The structured advisory payload lives in `raw_output` as the typed
    // `ToolOutput` (same conversion the Read branch consumes); the content
    // blocks carry only the model-facing message text and never contain the
    // advisory structure.
    let parsed = tc
        .raw_output
        .as_ref()
        .and_then(|raw| serde_json::from_value::<ToolOutput>(raw.clone()).ok())
        .and_then(|output| match output {
            ToolOutput::AskUserQuestion(out) => out.advisory,
            _ => None,
        });
    other.advisory = match (success, parsed) {
        (true, Some(advisory)) => {
            // A late/duplicate successful result re-merges into the SAME
            // card: keep the confirmed human-reply projection instead of
            // resetting an answered state. A replay-recovered card (no live
            // ext presentation) starts Unobserved.
            let (reply_status, reply_open_intent) = previous
                .as_ref()
                .map(|card| (card.reply_status, card.reply_open_intent))
                .unwrap_or((AdvisoryReplyStatus::Unobserved, false));
            Some(AdvisoryCard {
                // Live ext presentation supplied the source; a replay-recovered
                // card resolves the owning view's session at reply-open time.
                source_session_id: previous
                    .as_ref()
                    .map(|card| card.source_session_id.clone())
                    .unwrap_or_default(),
                tool_call_id: advisory.tool_call_id,
                questions: advisory.questions,
                status: AdvisoryCardStatus::Confirmed,
                reply_status,
                reply_open_intent,
            })
        }
        (true, None) => previous,
        (false, _) => previous.map(|mut card| {
            card.status = AdvisoryCardStatus::Failed;
            card
        }),
    };
}

fn tool_call_to_block(tc: &event_model::ToolCall, session_cwd: Option<&Path>) -> RenderBlock {
    if canonical_tool_kind(tc) == Some("skill") || effective_tool_name(tc) == "load_skill" {
        return skill_call_to_block(tc);
    }
    if let Some(block) = communication_tool_call_to_block(tc) {
        return RenderBlock::ToolCall(ToolCallBlock::Other(block));
    }
    if let Some(block) = system_control_tool_call_to_block(tc) {
        return RenderBlock::ToolCall(ToolCallBlock::Other(block));
    }
    let success = !matches!(tc.status, event_model::ToolCallStatus::Failed);
    let eff_name = effective_tool_name(tc);

    if matches!(eff_name, "search_tools" | "search_tool") {
        let names = IntegrationSearchToolCallBlock::requested_names(tc.raw_input.as_ref());
        let subject = match names {
            Some(ids) => ids
                .iter()
                .filter_map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            None => discovery_scope(tc, "group"),
        };
        let mut block = IntegrationSearchToolCallBlock::new(subject);
        block.selection = names.is_some();
        block.limit = tc
            .raw_input
            .as_ref()
            .and_then(|args| args.get("limit")?.as_u64());
        match tc.status {
            event_model::ToolCallStatus::Failed => {
                let fallback = if block.selection {
                    "Activation failed"
                } else {
                    "Search failed"
                };
                block = block.with_error(extract_tool_failure_message(tc, fallback));
            }
            event_model::ToolCallStatus::Completed => {
                block.pending = false;
                block.receipt = tc
                    .raw_output
                    .as_ref()
                    .and_then(|value| serde::Deserialize::deserialize(value).ok());
            }
            _ => {}
        }
        return RenderBlock::ToolCall(ToolCallBlock::IntegrationSearch(block));
    }

    // Tier 1 workspace built-ins whose tool name must win over generic `ToolKind::Search`/`Other`.
    if eff_name == "list_dir" || extract_raw_field(tc, "target_directory").is_some() {
        let raw_path = extract_raw_field(tc, "target_directory")
            .or_else(|| extract_raw_field(tc, "path"))
            .unwrap_or_else(|| ".".to_owned());
        let display_path = session_cwd.map_or_else(
            || make_relative_path(&raw_path),
            |cwd| {
                crate::scrollback::blocks::tool::structured::shorten_display_path(
                    &raw_path,
                    Some(cwd),
                )
            },
        );
        let mut block = ListDirToolCallBlock::new(display_path);
        if !success {
            block = block.with_error(extract_tool_failure_message(tc, "List directory failed"));
        } else if let Some(content) = extract_listdir_content(&tc.raw_output) {
            block = block.with_output(content);
        } else {
            let ct = content_text(tc);
            if !ct.is_empty() {
                block = block.with_output(ct);
            }
        }
        return RenderBlock::ToolCall(ToolCallBlock::ListDir(block));
    }

    if eff_name == "lsp" {
        let op = extract_raw_field(tc, "operation").unwrap_or_else(|| "query".to_owned());
        let title = format!("LSP: {op}");
        let query = extract_raw_field(tc, "query");
        let file_path = extract_raw_field(tc, "file_path");
        let line = tc
            .raw_input
            .as_ref()
            .and_then(|v| v.get("line"))
            .and_then(|v| v.as_u64());
        let character = tc
            .raw_input
            .as_ref()
            .and_then(|v| v.get("character"))
            .and_then(|v| v.as_u64());
        let summary = if let Some(q) = query.filter(|s| !s.is_empty()) {
            q
        } else if let Some(fp) = file_path.filter(|s| !s.is_empty()) {
            let short = crate::scrollback::blocks::tool::structured::shorten_display_path(
                &fp,
                session_cwd,
            );
            match (line, character) {
                (Some(l), Some(c)) => format!("{short}:{}:{}", l + 1, c + 1),
                (Some(l), None) => format!("{short}:{}", l + 1),
                _ => short,
            }
        } else {
            String::new()
        };
        let mut block = OtherToolCallBlock::new(title, summary).with_input_args(
            crate::scrollback::blocks::tool::structured::extract_structured_args(
                tc.raw_input.as_ref(),
                &[],
            ),
        );
        let ct = content_text(tc);
        if !success {
            if tool_lifecycle(tc) == Some("cancelled") {
                if !ct.is_empty() {
                    block.set_output_text(ct);
                }
                block.error = Some("Cancelled".into());
            } else {
                block.error = Some(extract_tool_failure_message(tc, "LSP failed"));
            }
        } else if !ct.is_empty() {
            block.set_output_text(ct);
        } else if let Some(extracted) = extract_use_tool_output(&tc.raw_output) {
            block.set_output_text(extracted);
        }
        return RenderBlock::ToolCall(ToolCallBlock::Other(block));
    }

    // Tier 3 MCP integration tools: Grow v3 direct `mcp__<server>__<tool>` and legacy `use_tool`.
    let is_direct_mcp = mcp::split_qualified_mcp_tool_name(eff_name).is_some();
    if is_direct_mcp
        || extract_raw_field(tc, "variant").as_deref() == Some("UseTool")
        || eff_name == "use_tool"
    {
        let tool_name = if is_direct_mcp {
            eff_name.to_owned()
        } else {
            extract_raw_field(tc, "tool_name").unwrap_or_else(|| tc.title.clone())
        };
        let mut block = UseToolCallBlock::new(tool_name);
        block.input_args = extract_use_tool_args(tc);
        let text = content_text(tc);
        if !success {
            if tool_lifecycle(tc) == Some("cancelled") {
                if !text.is_empty() {
                    block.output = Some(maybe_pretty_json(&text));
                }
                block.error = Some("Cancelled".into());
            } else {
                let err_msg = if !text.is_empty() {
                    unwrap_error_message(&text)
                } else {
                    extract_use_tool_output(&tc.raw_output)
                        .map(|s| unwrap_error_message(&s))
                        .unwrap_or_default()
                };
                block.error = Some(if err_msg.is_empty() {
                    "Tool call failed".into()
                } else {
                    err_msg
                });
            }
        } else if !text.is_empty() {
            block.output = Some(maybe_pretty_json(&text));
        } else if let Some(extracted) = extract_use_tool_output(&tc.raw_output) {
            block.output = Some(extracted);
        }
        return RenderBlock::ToolCall(ToolCallBlock::UseTool(block));
    }

    match tc.kind {
        event_model::ToolKind::Execute => {
            let command = execute_command_from_tool_call(tc);
            let header_display = peeled_if_changed(&command, session_cwd);
            let description = extract_raw_field(tc, "description");
            let is_bash_mode = tc
                .meta
                .as_ref()
                .and_then(|m| m.get("bash_mode"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some(bash) = extract_bash_output_from_value(&tc.raw_output) {
                let output_str = String::from_utf8_lossy(&bash.output);
                let mut block = ExecuteToolCallBlock::new(command).with_output(output_str.as_ref());
                block.bash_mode = is_bash_mode;
                block.header_display = header_display;
                if let Some(desc) = description {
                    block = block.with_description(desc);
                }
                if !success || bash.exit_code != 0 {
                    let error_msg = if let Some(sig) = &bash.signal {
                        sig.clone()
                    } else if bash.exit_code != 0 {
                        format!("exit code {}", bash.exit_code)
                    } else {
                        "Command failed".into()
                    };
                    block = block.with_error(error_msg);
                }
                RenderBlock::ToolCall(ToolCallBlock::Execute(block))
            } else {
                let mut block = ExecuteToolCallBlock::new(command);
                block.bash_mode = is_bash_mode;
                block.header_display = header_display;
                if let Some(desc) = description {
                    block = block.with_description(desc);
                } else if tool_lifecycle(tc) == Some("backgrounded") {
                    block = block.with_description("Backgrounded");
                }
                let text = content_text(tc);
                if !success {
                    if tool_lifecycle(tc) == Some("cancelled") {
                        if !text.is_empty() {
                            block = block.with_output(text);
                        }
                        block = block.with_error("Cancelled");
                    } else {
                        block = block.with_error(extract_tool_failure_message(tc, "Command failed"));
                    }
                } else if matches!(tc.status, event_model::ToolCallStatus::Completed)
                    && !text.is_empty()
                {
                    // A completed execute call whose output arrived as ACP
                    // content (e.g. Grow's local `! <cmd>` projection, which
                    // carries `output_text` as a plain string rather than a
                    // structured ToolOutput::Bash) must still render its output.
                    block = block.with_output(text);
                }
                RenderBlock::ToolCall(ToolCallBlock::Execute(block))
            }
        }
        event_model::ToolKind::Read => {
            let path = extract_raw_field(tc, "file_path")
                .or_else(|| extract_raw_field(tc, "target_file"))
                .or_else(|| extract_raw_field(tc, "path"))
                .unwrap_or_else(|| tc.title.clone());
            let mut block = ReadToolCallBlock::new(&path);
            if let Some(ref raw) = tc.raw_output
                && let Ok(ToolOutput::ReadFile(read_output)) =
                    serde_json::from_value::<ToolOutput>(raw.clone())
            {
                match read_output {
                    ReadFileOutput::FileContent(fc) => {
                        if fc.offset.is_some() || fc.limit.is_some() {
                            let off = fc.offset.unwrap_or(0);
                            let start = off + 1;
                            let end = fc
                                .limit
                                .map_or(fc.total_lines, |lim| (off + lim).min(fc.total_lines));
                            block = block.with_line_range(LineRange::new(start, end));
                        }
                        block = block.with_content(fc.raw_output, fc.total_lines);
                    }
                    ReadFileOutput::FileNotFound(msg)
                    | ReadFileOutput::IsADirectory(msg)
                    | ReadFileOutput::PermissionDenied(msg)
                    | ReadFileOutput::FileTooLarge(msg)
                    | ReadFileOutput::FileReadError(msg)
                    | ReadFileOutput::ImageSizeError(msg) => {
                        block = block.with_error(msg);
                    }
                    ReadFileOutput::ImageContent(_) => {
                        block.media_kind = Some(ReadMediaKind::Image);
                        block.image_ref =
                            crate::prompt_images::ScrollbackImageRef::from_path(&path);
                    }
                }
            } else if !success {
                block = block.with_error(extract_tool_failure_message(tc, "Read failed"));
            }
            RenderBlock::ToolCall(ToolCallBlock::Read(block))
        }
        event_model::ToolKind::Edit => {
            let raw_path = extract_raw_field(tc, "file_path")
                .or_else(|| extract_raw_field(tc, "filePath"))
                .or_else(|| extract_raw_field(tc, "target_file"))
                .or_else(|| extract_raw_field(tc, "path"));
            let path_from_title = raw_path.is_none();
            let path = raw_path.unwrap_or_else(|| tc.title.clone());
            let pending_edit = matches!(
                tc.status,
                event_model::ToolCallStatus::Pending | event_model::ToolCallStatus::InProgress
            );
            let untrusted_summary = (path_from_title && !pending_edit)
                || tc
                    .content
                    .iter()
                    .filter(|c| matches!(c, event_model::ToolCallContent::Diff(_)))
                    .count()
                    > 1;
            let is_write = is_write_tool(tc);
            let mut block = if success {
                let (hunks, _count) = crate::diff::extract_edit_hunks(tc);
                EditToolCallBlock::new(path, hunks)
            } else {
                let error_msg = extract_edit_error(tc);
                EditToolCallBlock::new(path, vec![]).with_error(error_msg)
            };
            if untrusted_summary {
                block = block.with_untrusted_summary();
            }
            if is_write {
                block = block.with_prefix("Creating ");
            }
            RenderBlock::ToolCall(ToolCallBlock::Edit(block))
        }
        event_model::ToolKind::Search => {
            let pattern = extract_raw_field(tc, "pattern")
                .or_else(|| extract_raw_field(tc, "glob_pattern"))
                .unwrap_or_else(|| tc.title.clone());
            let meta = extract_search_meta(tc);
            let grep = extract_grep_output(&tc.raw_output).unwrap_or_default();
            let mut block = SearchToolCallBlock::new(pattern);
            block.meta = meta;
            block.match_count = grep.match_count;
            block.file_matches = grep.file_matches;
            block.file_paths = grep.file_paths;
            if !success {
                block.error = Some(extract_tool_failure_message(tc, "Search failed"));
            }
            RenderBlock::ToolCall(ToolCallBlock::Search(block))
        }
        event_model::ToolKind::Fetch => {
            let url = extract_raw_field(tc, "url")
                .or_else(|| tc.title.strip_prefix("Fetch: ").map(str::to_owned))
                .unwrap_or_else(|| tc.title.clone());
            let mut block = WebFetchToolCallBlock::new(url);
            if let Some(ref raw) = tc.raw_output
                && let Ok(ToolOutput::WebFetch(WebFetchOutput::Content(content))) =
                    serde_json::from_value::<ToolOutput>(raw.clone())
            {
                block.status_code = Some(content.status_code);
                block.content_type = Some(content.content_type);
                block.bytes = Some(content.bytes);
            }
            if !success {
                block = block.with_error(extract_tool_failure_message(tc, "Fetch failed"));
            } else {
                let text = content_text(tc);
                if !text.is_empty() {
                    block.output = Some(text);
                }
            }
            RenderBlock::ToolCall(ToolCallBlock::WebFetch(block))
        }
        _ => {
            if is_execute_tool_function_name(&tc.title) {
                let command = execute_command_from_tool_call(tc);
                let header_display = peeled_if_changed(&command, session_cwd);
                if let Some(bash) = extract_bash_output_from_value(&tc.raw_output) {
                    let output_str = String::from_utf8_lossy(&bash.output);
                    let mut block =
                        ExecuteToolCallBlock::new(command).with_output(output_str.as_ref());
                    block.header_display = header_display;
                    if let Some(desc) = extract_raw_field(tc, "description") {
                        block = block.with_description(desc);
                    }
                    if !success || bash.exit_code != 0 {
                        let error_msg = if let Some(sig) = &bash.signal {
                            sig.clone()
                        } else if bash.exit_code != 0 {
                            format!("exit code {}", bash.exit_code)
                        } else {
                            "Command failed".into()
                        };
                        block = block.with_error(error_msg);
                    }
                    return RenderBlock::ToolCall(ToolCallBlock::Execute(block));
                }
                let mut block = ExecuteToolCallBlock::new(command);
                block.header_display = header_display;
                if let Some(desc) = extract_raw_field(tc, "description") {
                    block = block.with_description(desc);
                }
                if !success {
                    block = block.with_error(extract_tool_failure_message(tc, "Command failed"));
                }
                return RenderBlock::ToolCall(ToolCallBlock::Execute(block));
            }
            let name = tool_call_title(tc);
            let pending_other = matches!(
                tc.status,
                event_model::ToolCallStatus::Pending | event_model::ToolCallStatus::InProgress
            );
            let summary = if tc.title.is_empty() {
                extract_raw_field(tc, "path")
                    .or_else(|| extract_raw_field(tc, "url"))
                    .or_else(|| extract_raw_field(tc, "query"))
                    .or_else(|| pending_other.then(|| async_react_status_label(tc)).flatten().map(str::to_owned))
                    .unwrap_or_default()
            } else if tc.kind == event_model::ToolKind::Other {
                if pending_other {
                    async_react_status_label(tc).unwrap_or_default().to_owned()
                } else {
                    String::new()
                }
            } else {
                format!("{:?}", tc.kind).to_lowercase()
            };
            let mut block = OtherToolCallBlock::new(name.into_owned(), summary).with_input_args(
                crate::scrollback::blocks::tool::structured::extract_structured_args(
                    tc.raw_input.as_ref(),
                    &[],
                ),
            );
            let ct = content_text(tc);
            if !success {
                if tool_lifecycle(tc) == Some("cancelled") {
                    if !ct.is_empty() {
                        block.set_output_text(ct);
                    }
                    block.error = Some("Cancelled".into());
                } else {
                    block.error = Some(extract_tool_failure_message(tc, "Failed"));
                }
            } else if !ct.is_empty() {
                block.set_output_text(ct);
            } else if let Some(extracted) = extract_use_tool_output(&tc.raw_output) {
                block.set_output_text(extracted);
            }
            RenderBlock::ToolCall(ToolCallBlock::Other(block))
        }
    }
}

/// Project the structured `load_skill` call fields (both Solaris `id` and
/// legacy `name` payloads).
fn skill_call_to_block(tc: &event_model::ToolCall) -> RenderBlock {
    let input = tc.raw_input.as_ref();
    let output = tc
        .raw_output
        .as_ref()
        .filter(|value| value.get("type").and_then(serde_json::Value::as_str) == Some("Dynamic"))
        .and_then(|value| value.get("value"));
    let failure = tc.raw_output.as_ref();
    let status = match tc.status {
        event_model::ToolCallStatus::Completed => SkillDisplayStatus::Loaded,
        event_model::ToolCallStatus::Failed
            if failure.and_then(|value| value["error"].as_str())
                == Some("skill_group_not_published") =>
        {
            SkillDisplayStatus::Cancelled
        }
        event_model::ToolCallStatus::Failed => SkillDisplayStatus::Failed,
        _ => SkillDisplayStatus::Loading,
    };
    let error = match status {
        SkillDisplayStatus::Failed | SkillDisplayStatus::Cancelled => failure
            .and_then(|value| value["message"].as_str())
            .filter(|message| !message.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                let unwrapped = unwrap_error_message(&content_text(tc));
                (!unwrapped.is_empty()).then_some(unwrapped)
            }),
        _ => None,
    };
    let fallback_body = (!matches!(
        status,
        SkillDisplayStatus::Failed | SkillDisplayStatus::Cancelled
    ))
    .then(|| {
        tc.raw_output
            .as_ref()
            .and_then(|v| {
                v.get("body")
                    .or_else(|| v.get("content"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| Some(content_text(tc)).filter(|s| !s.is_empty()))
    })
    .flatten();
    let mut block = ToolCallBlock::skill_call(
        input
            .and_then(|value| value.get("name").or_else(|| value.get("id")))
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                output
                    .and_then(|value| value.get("skill_name"))
                    .and_then(serde_json::Value::as_str)
            })
            .or_else(|| {
                tc.raw_output
                    .as_ref()
                    .and_then(|v| v.get("id").or_else(|| v.get("name")))
                    .and_then(serde_json::Value::as_str)
            }),
        input
            .and_then(|value| value.get("resource"))
            .and_then(serde_json::Value::as_str),
        output
            .and_then(|value| value.get("args"))
            .and_then(serde_json::Value::as_str)
            .or_else(|| input.and_then(|value| value.get("args"))?.as_str()),
        output
            .and_then(|value| value.get("source"))
            .and_then(serde_json::Value::as_str),
        output
            .and_then(|value| value.get("prepared_body"))
            .and_then(serde_json::Value::as_str)
            .or(fallback_body.as_deref()),
        status,
        error,
    );
    if let ToolCallBlock::Skill(ref mut inner) = block {
        inner.input_args =
            crate::scrollback::blocks::tool::structured::extract_structured_args(input, &[]);
    }
    RenderBlock::ToolCall(block)
}
/// Display title for a tool call: its title, or the kind name when empty.
fn tool_call_title(tc: &event_model::ToolCall) -> Cow<'_, str> {
    if tc.title.is_empty() {
        Cow::Owned(format!("{:?}", tc.kind))
    } else {
        Cow::Borrowed(&tc.title)
    }
}
/// Extract text content from a ContentBlock.
fn extract_text_from_content(content: &event_model::ContentBlock) -> String {
    match content {
        event_model::ContentBlock::Text(t) => t.text.clone(),
        _ => String::new(),
    }
}
/// Extract text from tool call content blocks.
fn content_text(tc: &event_model::ToolCall) -> String {
    tc.content
        .iter()
        .filter_map(|c| match c {
            event_model::ToolCallContent::Content(event_model::Content {
                content: event_model::ContentBlock::Text(t),
                ..
            }) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
/// Check if a tool call is bg-task internal plumbing: terminal output/kill and
/// explicit sleep/await tools.
///
/// These are suppressed from scrollback because the tasks pane and turn status
/// bar provide cleaner visibility.
fn is_bg_plumbing_tool(tc: &event_model::ToolCall) -> bool {
    matches!(
        tc.title.as_str(),
        "get_command_output"
            | "kill_command_or_subagent"
            | "kill_task"
            | "AwaitShell"
            | "Await"
    ) || tc.title.starts_with("Await:")
        || tc.title.starts_with("Sleep ")
        || tc.title.starts_with("Kill task:")
        || canonical_tool_kind(tc) == Some("background_task_action")
        || tc
            .raw_input
            .as_ref()
            .and_then(|v| v.get("variant"))
            .and_then(|v| v.as_str())
            .is_some_and(|v| matches!(v, "TaskOutput" | "KillTask"))
}
/// Classify a *blocking* suppressed tool into the [`WaitingReason`] the turn is
/// waiting on, or `None` for suppressed tools that don't block the turn (e.g.
/// `conversation_spawn`, `kill_*`, `task_board`, goal, scheduler).
fn blocking_wait_reason(tc: &event_model::ToolCall) -> Option<WaitingReason> {
    let title = tc.title.as_str();
    let variant = tc
        .raw_input
        .as_ref()
        .and_then(|v| v.get("variant"))
        .and_then(|v| v.as_str());
    let kind = canonical_tool_kind(tc);
    if is_conversation_observe_tool(tc) {
        let conversation_ids = tc
            .raw_input
            .as_ref()
            .map(conversation_ids_from_raw_input)
            .unwrap_or_default();
        return Some(WaitingReason::ConversationObserve {
            conversation_ids,
            subject: None,
            waits: observe_waits(tc.raw_input.as_ref()),
        });
    }
    if variant == Some("TaskOutput")
        || kind == Some("background_task_action")
        || title == "get_command_output"
    {
        let task_ids = tc
            .raw_input
            .as_ref()
            .map(task_ids_from_raw_input)
            .unwrap_or_default();
        return Some(WaitingReason::TaskOutput {
            task_ids,
            subject: None,
            waits: timeout_waits(tc.raw_input.as_ref()),
        });
    }
    if matches!(title, "Await" | "AwaitShell")
        || title.starts_with("Await:")
        || title.starts_with("Sleep ")
    {
        return Some(WaitingReason::Sleep);
    }
    None
}

fn is_conversation_observe_tool(tc: &event_model::ToolCall) -> bool {
    effective_tool_name(tc) == "conversation_observe"
}

/// Whether `conversation_observe` actually blocks: `wait: true` in `raw_input`.
/// Missing input or `wait: false` means a non-blocking observation poll.
fn observe_waits(raw: Option<&serde_json::Value>) -> bool {
    raw.and_then(|v| v.get("wait"))
        .and_then(|v| v.as_bool())
        == Some(true)
}

/// Whether the terminal-output tool call actually blocks: `timeout_ms > 0` in raw_input.
/// Missing input / missing field / 0 all mean an instant poll.
fn timeout_waits(raw: Option<&serde_json::Value>) -> bool {
    raw.and_then(|v| v.get("timeout_ms"))
        .and_then(|v| v.as_u64())
        .is_some_and(|t| t > 0)
}
/// Extract `task_ids` from a terminal-output tool's raw_input JSON.
fn task_ids_from_raw_input(raw: &serde_json::Value) -> Vec<String> {
    ids_from_raw_input(raw, "task_ids", "task_id")
}

/// Extract target conversation IDs from Solaris `conversation_observe` raw_input.
fn conversation_ids_from_raw_input(raw: &serde_json::Value) -> Vec<String> {
    let ids = ids_from_raw_input(raw, "conversationIds", "conversationId");
    if !ids.is_empty() {
        return ids;
    }
    ids_from_raw_input(raw, "conversation_ids", "targetId")
}

fn ids_from_raw_input(raw: &serde_json::Value, list_key: &str, singular_key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::<String>::new();
    if let Some(arr) = raw.get(list_key).and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(id) = v.as_str() {
                let id = id.trim();
                if !id.is_empty() && seen.insert(id.to_string()) {
                    out.push(id.to_string());
                }
            }
        }
    }
    if out.is_empty()
        && let Some(id) = raw.get(singular_key).and_then(|v| v.as_str())
    {
        let id = id.trim();
        if !id.is_empty() {
            out.push(id.to_string());
        }
    }
    out
}
/// Check if a tool call is a background execute (`is_background=true`).
///
/// These are deferred from scrollback — the `grow/task_backgrounded`
/// notification creates a `BgTask` block instead of an `Execute` block.
///
/// Eager ACP messages often use `kind=Other` with `title=run_terminal_command`
/// before the kind is refined to Execute — still treat those as execute tools
/// when `raw_input` requests background so we don't flash the function name.
fn is_bg_tool(tc: &event_model::ToolCall) -> bool {
    let looks_like_execute =
        tc.kind == event_model::ToolKind::Execute || is_execute_tool_function_name(&tc.title);
    looks_like_execute
        && tc
            .raw_input
            .as_ref()
            .and_then(|v| v.get("is_background"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
}
/// Check if an Edit-kind tool call is a whole-file write (write / write_file)
/// rather than a targeted replacement (search_replace / edit).
fn is_write_tool(tc: &event_model::ToolCall) -> bool {
    matches!(effective_tool_name(tc), "write" | "write_file")
        || is_write_variant(
            tc.raw_input
                .as_ref()
                .and_then(|v| v.get("variant"))
                .and_then(|v| v.as_str()),
        )
}
/// Extract the serde variant tag from a tool call's `raw_input.variant`.
///
/// Shared helper for all `is_*_tool` suppression checks — avoids
/// duplicating the `.as_ref()?.get("variant")?.as_str()` chain.
fn extract_variant(tc: &event_model::ToolCall) -> Option<&str> {
    tc.raw_input.as_ref()?.get("variant")?.as_str()
}
/// Twin without the optional-toolset spelling.
fn is_write_variant(variant: Option<&str>) -> bool {
    matches!(variant, Some("Write"))
}
/// Twin without the optional-toolset spelling.
fn is_todo_variant(variant: Option<&str>) -> bool {
    matches!(variant, Some("TodoWrite"))
}
/// Check if a tool call is a task-board / todo tool (`task_board`, `todo_write`).
///
/// Suppressed from scrollback because the dedicated todo pane provides
/// structured live visibility.
fn is_todo_tool(tc: &event_model::ToolCall) -> bool {
    matches!(
        effective_tool_name(tc),
        "task_board" | "todo_write" | "TodoWrite" | "Updating plan"
    ) || is_todo_variant(extract_variant(tc))
}
/// Check if a tool call spawns a child conversation (`conversation_spawn`).
///
/// Suppressed from scrollback because the Conversation lifecycle block and
/// Conversations pane own its visibility. Non-blocking in Solaris v3.
fn is_conversation_spawn_tool(tc: &event_model::ToolCall) -> bool {
    effective_tool_name(tc) == "conversation_spawn"
}
fn is_goal_tool(tc: &event_model::ToolCall) -> bool {
    tc.title == "update_goal"
        || tc.title.starts_with("Goal:")
        || matches!(extract_variant(tc), Some("UpdateGoal"))
}
/// Check if a tool call is a scheduler tool (scheduler_create/delete/list).
///
/// Suppressed from scrollback because the tasks pane provides visibility.
/// Uses convention-based prefixes rather than exhaustive names.
fn is_scheduler_tool(tc: &event_model::ToolCall) -> bool {
    tc.title.starts_with("scheduler_")
        || extract_variant(tc).is_some_and(|v| v.starts_with("Scheduler"))
}
/// Extract a string field from raw_input JSON.
fn extract_raw_field(tc: &event_model::ToolCall, field: &str) -> Option<String> {
    tc.raw_input
        .as_ref()
        .and_then(|v| v.get(field))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Unwrap a Solaris JSON error receipt (e.g. `{"error":{"code":"...","message":"..."}}`)
/// or plain error text into a clean, human-readable failure message for scrollback display.
fn unwrap_error_message(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        if let Some(err) = val.get("error") {
            if let Some(s) = err.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return s.to_owned();
            }
            if let Some(obj) = err.as_object() {
                let msg = obj
                    .get("details")
                    .and_then(|d| {
                        d.get("message")
                            .or_else(|| d.get("reason"))
                            .or_else(|| d.get("error"))
                    })
                    .or_else(|| obj.get("message"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(m) = msg {
                    return m.to_owned();
                }
                if let Some(c) = obj
                    .get("code")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return c.to_owned();
                }
            }
        }
        if let Some(m) = val
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return m.to_owned();
        }
    }
    trimmed.to_owned()
}

/// Extract a human-readable error message from a failed/cancelled tool call,
/// preserving `"Cancelled"` for cancelled lifecycles and unwrapping Solaris JSON receipts.
fn extract_tool_failure_message(tc: &event_model::ToolCall, fallback: &str) -> String {
    if tool_lifecycle(tc) == Some("cancelled") {
        return "Cancelled".to_owned();
    }
    let unwrapped = unwrap_error_message(&content_text(tc));
    if !unwrapped.is_empty() {
        return unwrapped;
    }
    fallback.to_owned()
}

/// Extract a concrete, user-friendly error message from a failed Edit tool call.
fn extract_edit_error(tc: &event_model::ToolCall) -> String {
    use tools::types::output::SearchReplaceOutput;
    let non_empty = |msg: String, fallback: &str| -> String {
        let trimmed = msg.trim();
        if trimmed.is_empty() {
            fallback.to_owned()
        } else {
            trimmed.to_owned()
        }
    };
    if let Some(ref raw) = tc.raw_output
        && let Ok(ToolOutput::SearchReplace(sr)) = serde_json::from_value::<ToolOutput>(raw.clone())
    {
        return match sr {
            SearchReplaceOutput::InvalidInput(msg) => non_empty(msg, "Invalid input"),
            SearchReplaceOutput::FileNotFound(msg) => non_empty(msg, "File not found"),
            SearchReplaceOutput::MultipleMatchesFound(msg) => {
                non_empty(msg, "Multiple matches found")
            }
            SearchReplaceOutput::FileAlreadyExists(msg) => non_empty(msg, "File already exists"),
            SearchReplaceOutput::FilenameTooLong(msg) => non_empty(msg, "Filename too long"),
            SearchReplaceOutput::NoMatchesFound(_) => {
                extract_tool_failure_message(tc, "No matches found")
            }
            SearchReplaceOutput::EditsApplied(_) => extract_tool_failure_message(tc, "Edit failed"),
        };
    }
    extract_tool_failure_message(tc, "Edit failed")
}
/// Extract search input metadata from a tool call's rawInput.
fn extract_search_meta(tc: &event_model::ToolCall) -> SearchInputMeta {
    let raw = match tc.raw_input.as_ref() {
        Some(v) => v,
        None => return SearchInputMeta::default(),
    };
    let str_field = |name: &str| -> Option<String> {
        raw.get(name)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    };
    let bool_field =
        |name: &str| -> bool { raw.get(name).and_then(|v| v.as_bool()).unwrap_or(false) };
    let output_mode_str = raw.get("output_mode").and_then(|v| v.as_str());
    let path = str_field("path")
        .or_else(|| str_field("target_directory"))
        .map(|p| make_relative_path(&p))
        .filter(|p| p != ".");
    SearchInputMeta {
        path,
        glob: str_field("glob"),
        output_mode: SearchOutputMode::from_str_opt(output_mode_str),
        case_insensitive: bool_field("-i"),
        file_type: str_field("type"),
        multiline: bool_field("multiline"),
    }
}
/// Extract BashOutput from a serde_json::Value containing ToolOutput::Bash.
fn extract_bash_output_from_value(raw: &Option<serde_json::Value>) -> Option<BashOutput> {
    let val = raw.as_ref()?;
    match serde_json::from_value::<ToolOutput>(val.clone()) {
        Ok(ToolOutput::Bash(bash)) => Some(bash),
        _ => None,
    }
}
/// Extracted grep search results.
#[derive(Default)]
struct GrepResult {
    match_count: usize,
    file_matches: Vec<SearchFileMatch>,
    /// File paths only (for files_with_matches output mode).
    file_paths: Vec<String>,
}
/// Extract grep search results from raw_output.
fn extract_grep_output(raw: &Option<serde_json::Value>) -> Option<GrepResult> {
    let val = raw.as_ref()?;
    match serde_json::from_value::<ToolOutput>(val.clone()) {
        Ok(ToolOutput::GrepSearch(grep)) => {
            let file_matches: Vec<SearchFileMatch> = grep
                .file_matches
                .into_iter()
                .map(|fm| SearchFileMatch {
                    path: make_relative_path(&fm.path),
                    matches: fm
                        .matches
                        .into_iter()
                        .map(|m| SearchLineMatch {
                            line_number: m.line_number,
                            content: m.content,
                        })
                        .collect(),
                })
                .collect();
            let file_paths = if file_matches.is_empty() && grep.match_count > 0 {
                let stdout_str = String::from_utf8_lossy(&grep.stdout);
                parse_file_paths_from_stdout(&stdout_str)
            } else {
                vec![]
            };
            Some(GrepResult {
                match_count: grep.match_count,
                file_matches,
                file_paths,
            })
        }
        _ => None,
    }
}
/// Parse file paths from grep stdout in workspace_result XML format.
///
/// The stdout format is:
/// ```text
/// <workspace_result workspace_path="/path">
/// Found N files
/// /path/to/file1.rs
/// /path/to/file2.rs
/// </workspace_result>
/// ```
fn parse_file_paths_from_stdout(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('<') && !line.starts_with("Found "))
        .map(make_relative_path)
        .collect()
}
/// Extract directory listing content from rawOutput.
fn extract_listdir_content(raw: &Option<serde_json::Value>) -> Option<String> {
    let val = raw.as_ref()?;
    match serde_json::from_value::<ToolOutput>(val.clone()) {
        Ok(ToolOutput::ListDir(tools::types::output::ListDirOutput::Content(c))) => Some(c.content),
        _ => None,
    }
}
/// Extract the agent's advertised toolset from
/// `AvailableCommandsUpdate.meta`.
///
/// Wire format set by the shell: `{"tools": ["read_file", ...]}`.
/// Returns `None` if `meta` is absent, has no `tools` array, or the
/// array contains no string entries (defensive against future shape
/// drift). An empty `Vec` would mean "the shell told us there are zero
/// tools" -- pager `CommandRegistry::set_available_tools(empty)` then
/// hides every tool-gated command.
fn parse_tools_meta(meta: Option<&event_model::Meta>) -> Option<Vec<String>> {
    let arr = meta?.get("tools")?.as_array()?;
    Some(
        arr.iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
    )
}

fn parse_behavior_availability_meta(
    meta: Option<&event_model::Meta>,
) -> Option<tools::types::BehaviorAvailability> {
    serde_json::from_value(meta?.get("grow/behaviorAvailability")?.clone()).ok()
}
/// Compact one-line description of a `SessionUpdate` for the always-on
/// `acp_update` log target.
///
/// Deliberately avoids serializing payloads: emits variant names, ids,
/// statuses, and *sizes* only, so the line stays O(100B) no matter how large
/// the update is. Full payloads go to the opt-in `acp_update_payload` target.
fn update_summary(update: &event_model::SessionUpdate) -> String {
    match update {
        event_model::SessionUpdate::UserMessageChunk(chunk) => {
            format!(
                "user_message_chunk {}",
                content_block_summary(&chunk.content)
            )
        }
        event_model::SessionUpdate::AgentMessageChunk(chunk) => {
            format!(
                "agent_message_chunk {}",
                content_block_summary(&chunk.content)
            )
        }
        event_model::SessionUpdate::AgentThoughtChunk(chunk) => {
            format!(
                "agent_thought_chunk {}",
                content_block_summary(&chunk.content)
            )
        }
        event_model::SessionUpdate::ToolCall(tc) => {
            format!(
                "tool_call id={} kind={:?} status={:?} title={:?} content={} raw_input={}",
                tc.tool_call_id.0,
                tc.kind,
                tc.status,
                tc.title,
                tc.content.len(),
                tc.raw_input
                    .as_ref()
                    .map_or_else(|| "none".to_string(), json_size_hint),
            )
        }
        event_model::SessionUpdate::ToolCallUpdate(tcu) => {
            let f = &tcu.fields;
            format!(
                "tool_call_update id={} status={:?} title={:?} content={} raw_output={}",
                tcu.tool_call_id.0,
                f.status,
                f.title,
                f.content
                    .as_ref()
                    .map_or_else(|| "none".to_string(), |c| c.len().to_string()),
                f.raw_output
                    .as_ref()
                    .map_or_else(|| "none".to_string(), json_size_hint),
            )
        }
        event_model::SessionUpdate::Plan(plan) => format!("plan entries={}", plan.entries.len()),
        event_model::SessionUpdate::AvailableCommandsUpdate(u) => {
            format!(
                "available_commands_update commands={}",
                u.available_commands.len()
            )
        }
        event_model::SessionUpdate::CurrentModeUpdate(u) => {
            format!("current_mode_update mode={}", u.current_mode_id.0)
        }
    }
}
/// Compact description of a `ContentBlock`: type plus payload size in bytes.
fn content_block_summary(content: &event_model::ContentBlock) -> String {
    match content {
        event_model::ContentBlock::Text(t) => format!("text={}B", t.text.len()),
        event_model::ContentBlock::Image(i) => {
            format!("image={}B mime={}", i.data.len(), i.mime_type)
        }
        event_model::ContentBlock::Audio(a) => {
            format!("audio={}B mime={}", a.data.len(), a.mime_type)
        }
        event_model::ContentBlock::ResourceLink(r) => format!("resource_link={}", r.uri),
        event_model::ContentBlock::Resource(_) => "resource".to_string(),
    }
}
/// Cheap size descriptor for a `serde_json::Value` without serializing it.
///
/// Strings report byte length; arrays report element count (bash raw_output
/// is a `Vec<u8>`, so element count == output bytes); objects report key
/// count plus the summed size of direct string/array members (one level, no
/// recursion). This keeps the cost O(top-level members), never O(payload).
fn json_size_hint(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(_) => "bool".to_string(),
        Value::Number(_) => "number".to_string(),
        Value::String(s) => format!("str({}B)", s.len()),
        Value::Array(a) => format!("arr({})", a.len()),
        Value::Object(o) => {
            let inner: usize = o
                .values()
                .map(|m| match m {
                    Value::String(s) => s.len(),
                    Value::Array(a) => a.len(),
                    _ => 0,
                })
                .sum();
            format!("obj({} keys, ~{}B)", o.len(), inner)
        }
    }
}
/// Compact rendering of the interesting `NotificationMeta` fields.
fn meta_summary(meta: &NotificationMeta) -> String {
    format!(
        "seq={} tokens={} prompt={} stream_start={}",
        meta.event_seq
            .map_or_else(|| "-".to_string(), |v| v.to_string()),
        meta.context_used_tokens
            .map_or_else(|| "-".to_string(), |v| v.to_string()),
        meta.prompt_id.as_deref().unwrap_or("-"),
        meta.stream_start_ms
            .map_or_else(|| "-".to_string(), |v| v.to_string()),
    )
}
fn discovery_scope(tc: &event_model::ToolCall, scope: &str) -> String {
    let query = extract_raw_field(tc, "query").unwrap_or_default();
    match extract_raw_field(tc, scope) {
        Some(group) => format!("{group} · {query}"),
        None => query,
    }
}

/// Extract output text from a use_tool's raw_output.
///
/// MCP tools don't put content in ACP content blocks — they only set raw_output.
/// This extracts the text from ToolOutput::MCP, ToolOutput::Text, or
/// ToolOutput::Dynamic variants.
fn extract_use_tool_output(raw: &Option<serde_json::Value>) -> Option<String> {
    let val = raw.as_ref()?;
    if let Ok(output) = serde_json::from_value::<ToolOutput>(val.clone()) {
        let text = match output {
            ToolOutput::MCP(mcp) => {
                use tools::types::output::MCPOutputDetails;
                match mcp.output() {
                    MCPOutputDetails::OkayOutput(s) | MCPOutputDetails::Error(s) => s.clone(),
                }
            }
            ToolOutput::Text(text) => text.text,
            ToolOutput::Dynamic(v) => {
                return Some(serde_json::to_string_pretty(&v).unwrap_or_default());
            }
            _ => return None,
        };
        return Some(maybe_pretty_json(&text));
    }
    match val {
        serde_json::Value::String(s) if !s.is_empty() => Some(maybe_pretty_json(s)),
        serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
            serde_json::to_string_pretty(val).ok().filter(|s| !s.is_empty())
        }
        _ => None,
    }
}
/// If the string is valid JSON, pretty-print it. Otherwise return as-is.
fn maybe_pretty_json(s: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(s) {
        serde_json::to_string_pretty(&v).unwrap_or_else(|_| s.to_owned())
    } else {
        s.to_owned()
    }
}
/// Extract input arguments from an MCP tool call (`raw_input.tool_input` for
/// legacy `use_tool`, or `raw_input` directly for Grow v3 `mcp__<server>__<tool>`).
fn extract_use_tool_args(tc: &event_model::ToolCall) -> Vec<(String, String)> {
    let Some(raw) = tc.raw_input.as_ref() else {
        return Vec::new();
    };
    let target = raw.get("tool_input").unwrap_or(raw);
    crate::scrollback::blocks::tool::structured::extract_structured_args(Some(target), &[])
}
/// Convert an absolute path to relative by stripping the current working directory.
fn make_relative_path(path: &str) -> String {
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_str = cwd.to_string_lossy();
        if let Some(rel) = path.strip_prefix(cwd_str.as_ref()) {
            let rel = rel.strip_prefix('/').unwrap_or(rel);
            return if rel.is_empty() {
                ".".to_string()
            } else {
                rel.to_string()
            };
        }
    }
    path.to_string()
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    /// Default meta with no timestamps (simulates old shell or tests that
    /// don't care about timing).
    fn meta() -> NotificationMeta {
        NotificationMeta::default()
    }
    fn agent_chunk(text: &str) -> event_model::SessionUpdate {
        event_model::SessionUpdate::AgentMessageChunk(event_model::ContentChunk::new(event_model::ContentBlock::Text(
            event_model::TextContent::new(text.to_string()),
        )))
    }
    fn thought_chunk(text: &str) -> event_model::SessionUpdate {
        event_model::SessionUpdate::AgentThoughtChunk(event_model::ContentChunk::new(event_model::ContentBlock::Text(
            event_model::TextContent::new(text.to_string()),
        )))
    }
    #[test]
    fn skill_projection_uses_grow_tool_kind_and_structured_result() {
        let tc = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("skill")), "load_skill")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(
                serde_json::json!({"name":"user:commit","args":"--amend"}),
            ))
            .raw_output(Some(
                serde_json::to_value(tools::types::output::ToolOutput::from(
                    tools::implementations::grow_build::load_skill::LoadSkillOutput {
                        skill_name: "commit".into(),
                        source: "/skills/commit/SKILL.md".into(),
                        args: "--amend".into(),
                        prepared_body: "Do the commit safely.".into(),
                    },
                ))
                .unwrap(),
            ))
            .meta(Some(
                [("grow/tool".to_owned(), serde_json::json!({"kind":"skill"}))]
                    .into_iter()
                    .collect(),
            ));

        let RenderBlock::ToolCall(ToolCallBlock::Skill(block)) = tool_call_to_block(&tc, None)
        else {
            panic!("grow/tool kind=skill should produce an explicit skill row");
        };
        assert_eq!(block.name, "Skill: user:commit");
        assert_eq!(block.summary, "Loaded · args: --amend");
        assert_eq!(
            block.output.as_deref(),
            Some("Source: /skills/commit/SKILL.md\n\nPrepared body:\nDo the commit safely.")
        );
    }

    #[test]
    fn collapsed_skill_rows_identify_the_requested_resource_across_updates() {
        use crate::scrollback::DisplayMode;
        use serde_json::json;

        let mut meta = event_model::Meta::new();
        meta.insert("grow/tool".into(), json!({"kind": "skill"}));
        for resource in [
            None,
            Some("references/handoffs.md"),
            Some("examples/handoffs.md"),
        ] {
            let mut input = json!({"name": "software-engineering"});
            let mut title = "Skill software-engineering".to_owned();
            if let Some(path) = resource {
                input["resource"] = json!(path);
                title.push_str(&format!(" · {path}"));
            }
            let call = event_model::ToolCall::new("skill-1", "load_skill")
                .status(event_model::ToolCallStatus::InProgress)
                .raw_input(Some(input))
                .meta(Some(meta.clone()));
            let completed = merge_tool_call_update(
                call.clone(),
                event_model::ToolCallUpdate::new(
                    call.tool_call_id.clone(),
                    event_model::ToolCallUpdateFields::new().status(event_model::ToolCallStatus::Completed),
                ),
            );
            for (call, status) in [(&call, "Loading"), (&completed, "Loaded")] {
                let mut entry = ScrollbackEntry::new(tool_call_to_block(call, None))
                    .with_display_mode(DisplayMode::Collapsed);
                let lines = &entry.output(80, &Default::default(), None).lines;
                assert_eq!(lines.len(), 1);
                assert!(
                    lines[0]
                        .content
                        .to_string()
                        .ends_with(&format!("{title}  {status}"))
                );
            }
        }
    }

    #[test]
    fn narrow_skill_rows_keep_qualified_names_resource_suffixes_and_outcomes() {
        use crate::scrollback::DisplayMode;
        use serde_json::json;

        for (name, file, terminal, raw_output, label, reason) in [
            (
                "user:guide",
                Some("first.md"),
                event_model::ToolCallStatus::Completed,
                json!({"type":"Dynamic","value":{"skill_name":"guide"}}),
                "Loaded",
                None,
            ),
            (
                "review:guide",
                Some("second.md"),
                event_model::ToolCallStatus::Failed,
                json!({"error":"skill_not_loaded","message":"Resource loads do not accept args"}),
                "Failed",
                Some("Resource loads do not accept args"),
            ),
            (
                "review:guide",
                None,
                event_model::ToolCallStatus::Failed,
                json!({"error":"skill_group_not_published"}),
                "Cancelled",
                Some("The skill group was not published."),
            ),
        ] {
            let mut input = json!({"name":name});
            let mut title = format!("Skill: {name}");
            if let Some(file) = file {
                let resource =
                    format!("references/共享/architecture/implementation/guidelines/{file}");
                title.push_str(&format!(" · {resource}"));
                input["resource"] = json!(resource);
            }
            if label == "Failed" {
                input["args"] = json!("--invalid");
            }
            let call = event_model::ToolCall::new("skill", "load_skill")
                .meta(json!({"grow/tool":{"kind":"skill"}}).as_object().cloned())
                .raw_input(Some(input))
                .status(terminal)
                .raw_output(Some(raw_output));
            let block = tool_call_to_block(&call, None);
            let RenderBlock::ToolCall(ToolCallBlock::Skill(skill)) = &block else {
                panic!("expected an explicit Skill");
            };
            assert_eq!(skill.name, title);
            assert_eq!(skill.error.as_deref(), reason);
            for mode in [DisplayMode::Collapsed, DisplayMode::Truncated] {
                let mut entry = ScrollbackEntry::new(block.clone()).with_display_mode(mode);
                let output = entry.output(64, &Default::default(), None);
                let header = &output.lines[0].content;
                assert!(header.width() <= 64);
                let header = header.to_string();
                assert!(header.contains(name) && header.ends_with(label), "{header}");
                if let Some(file) = file {
                    assert!(header.contains(file), "{header}");
                }
                if let (DisplayMode::Truncated, Some(reason)) = (mode, reason) {
                    assert!(
                        output
                            .lines
                            .iter()
                            .skip(1)
                            .any(|line| line.content.to_string().contains(reason))
                    );
                }
            }
        }
    }

    #[test]
    fn skill_title_without_grow_tool_kind_stays_generic() {
        let tc = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("generic")), "skill: deploy")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed);
        assert!(matches!(
            tool_call_to_block(&tc, None),
            RenderBlock::ToolCall(ToolCallBlock::Other(_))
        ));
    }
    fn tool_call(id: &str, kind: event_model::ToolKind, title: &str) -> event_model::SessionUpdate {
        event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from(id)), title.to_string())
                .kind(kind)
                .status(event_model::ToolCallStatus::Pending)
                .content(vec![])
                .locations(vec![]),
        )
    }
    fn tool_call_completed(id: &str, kind: event_model::ToolKind, title: &str) -> event_model::SessionUpdate {
        event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from(id)), title.to_string())
                .kind(kind)
                .status(event_model::ToolCallStatus::Completed)
                .content(vec![])
                .locations(vec![]),
        )
    }
    fn tool_update_completed(id: &str) -> event_model::SessionUpdate {
        event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(id)),
            event_model::ToolCallUpdateFields::new().status(Some(event_model::ToolCallStatus::Completed)),
        ))
    }
    fn user_message(text: &str) -> event_model::SessionUpdate {
        event_model::SessionUpdate::UserMessageChunk(event_model::ContentChunk::new(event_model::ContentBlock::Text(
            event_model::TextContent::new(text.to_string()),
        )))
    }
    fn user_message_with_id(text: &str, message_id: &str) -> event_model::SessionUpdate {
        event_model::SessionUpdate::UserMessageChunk(
            event_model::ContentChunk::new(event_model::ContentBlock::Text(event_model::TextContent::new(
                text.to_string(),
            )))
            .meta(
                serde_json::json!({
                    (user_message_chunk_meta::MESSAGE_ID): message_id,
                })
                .as_object()
                .cloned(),
            ),
        )
    }
    #[test]
    fn hook_occurrence_identity_deduplicates_live_and_reconnect_projection() {
        let mut tracker = StreamUpdateTracker::new();
        assert!(tracker.claim_hook_occurrence("hook-1"));
        assert!(!tracker.claim_hook_occurrence("hook-1"));
        assert!(tracker.claim_hook_occurrence("hook-2"));
    }
    #[test]
    fn streaming_agent_message() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        assert!(tracker.handle_update(agent_chunk("Hello "), &meta(), &mut sb));
        assert!(tracker.handle_update(agent_chunk("world!"), &meta(), &mut sb));
        assert_eq!(sb.len(), 1);
        assert!(tracker.current_agent_msg.is_some());
    }
    #[test]
    fn live_interjection_reconciles_replay_echo_by_message_id() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let optimistic = crate::scrollback::blocks::UserPromptBlock::interjection("hello")
            .with_message_id("message-1");
        sb.push_block(RenderBlock::UserPrompt(optimistic));

        assert!(!tracker.handle_update(
            user_message_with_id("hello", "message-1"),
            &meta(),
            &mut sb,
        ));
        assert_eq!(sb.len(), 1, "replay must reuse the live interjection row");
    }
    #[test]
    fn repeated_acp_echo_with_same_message_id_is_idempotent() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();

        assert!(tracker.handle_update(
            user_message_with_id("hello", "message-1"),
            &meta(),
            &mut sb,
        ));
        assert!(!tracker.handle_update(
            user_message_with_id("hello", "message-1"),
            &meta(),
            &mut sb,
        ));
        assert_eq!(sb.len(), 1, "message identity must make replay idempotent");
    }
    #[test]
    fn streaming_thinking() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        assert!(tracker.handle_update(thought_chunk("Let me think"), &meta(), &mut sb));
        assert!(tracker.handle_update(thought_chunk("..."), &meta(), &mut sb));
        assert_eq!(sb.len(), 1);
        assert!(tracker.current_thinking.is_some());
    }

    fn sampling_meta(request_id: &str, attempt: u32) -> NotificationMeta {
        NotificationMeta {
            sampling_request_id: Some(request_id.to_owned()),
            sampling_attempt: Some(attempt),
            ..NotificationMeta::default()
        }
    }

    #[test]
    fn replayed_sampling_attribution_does_not_reopen_or_retract_history() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_sampling_attempt(
            "history".into(),
            1,
            SamplingAttemptState::Accepted,
            &mut sb,
        );
        let mut historical = sampling_meta("history", 1);
        historical.is_replay = true;
        assert!(tracker.handle_update(agent_chunk("accepted history"), &historical, &mut sb));
        assert!(tracker.sampling_preview_entries.is_empty());
        tracker.handle_sampling_attempt("live".into(), 1, SamplingAttemptState::Started, &mut sb);
        assert!(tracker.handle_update(
            agent_chunk("live preview"),
            &sampling_meta("live", 1),
            &mut sb
        ));
        tracker.handle_sampling_attempt("live".into(), 1, SamplingAttemptState::Discarded, &mut sb);
        assert_eq!(sb.len(), 1);
        let RenderBlock::AgentMessage(message) = &sb.get(0).unwrap().block else {
            panic!("history")
        };
        assert_eq!(message.text(), "accepted history");
    }

    #[test]
    fn discarded_sampling_attempt_removes_text_and_rejects_late_chunks() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let old_meta = sampling_meta("request", 1);
        assert!(!tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Started,
            &mut sb,
        ));
        assert!(tracker.handle_update(agent_chunk("old preview"), &old_meta, &mut sb));
        assert_eq!(sb.len(), 1);

        assert!(tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Discarded,
            &mut sb,
        ));
        assert_eq!(sb.len(), 0, "discard removes only the old preview entry");
        assert!(!tracker.handle_update(agent_chunk("late old"), &old_meta, &mut sb));
        assert_eq!(
            sb.len(),
            0,
            "late chunks from discarded attempts are ignored"
        );

        let new_meta = sampling_meta("request", 2);
        assert!(!tracker.handle_sampling_attempt(
            "request".to_owned(),
            2,
            SamplingAttemptState::Started,
            &mut sb,
        ));
        assert!(tracker.handle_update(agent_chunk("accepted preview"), &new_meta, &mut sb));
        assert_eq!(sb.len(), 1);
        assert!(!tracker.handle_sampling_attempt(
            "request".to_owned(),
            2,
            SamplingAttemptState::Accepted,
            &mut sb,
        ));
        assert!(
            !tracker.handle_update(agent_chunk("late accepted"), &new_meta, &mut sb),
            "accepted attempts must reject late preview chunks"
        );
        assert_eq!(sb.len(), 1);
        let RenderBlock::AgentMessage(message) = &sb.get(0).expect("new preview").block else {
            panic!("expected agent message preview");
        };
        assert_eq!(message.text(), "accepted preview");
    }

    #[test]
    fn untagged_text_is_separated_from_sampling_preview_before_discard() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let tagged = sampling_meta("request", 1);
        tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Started,
            &mut sb,
        );
        assert!(tracker.handle_update(agent_chunk("sampled"), &tagged, &mut sb));
        assert!(tracker.handle_update(agent_chunk("external"), &meta(), &mut sb));
        assert_eq!(sb.len(), 2, "untagged text gets its own entry");

        assert!(tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Discarded,
            &mut sb,
        ));
        assert_eq!(sb.len(), 1, "discard must preserve untagged text");
        let RenderBlock::AgentMessage(message) = &sb.get(0).expect("external text").block else {
            panic!("expected untagged agent message");
        };
        assert_eq!(message.text(), "external");
    }

    #[test]
    fn untagged_thought_is_separated_from_sampling_preview_before_discard() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let tagged = sampling_meta("request", 1);
        tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Started,
            &mut sb,
        );
        assert!(tracker.handle_update(thought_chunk("sampled thought"), &tagged, &mut sb));
        assert!(tracker.handle_update(thought_chunk("external thought"), &meta(), &mut sb));
        assert_eq!(sb.len(), 2, "untagged thought gets its own entry");

        assert!(tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Discarded,
            &mut sb,
        ));
        assert_eq!(sb.len(), 1, "discard must preserve untagged thought");
        let RenderBlock::Thinking(thought) = &sb.get(0).expect("external thought").block else {
            panic!("expected untagged thought");
        };
        assert_eq!(thought.text(), "external thought");
    }

    #[test]
    fn stale_started_attempt_cannot_rewind_active_attempt() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Started,
            &mut sb,
        );
        tracker.handle_sampling_attempt(
            "request".to_owned(),
            2,
            SamplingAttemptState::Started,
            &mut sb,
        );
        assert!(!tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Started,
            &mut sb,
        ));
        let old_meta = sampling_meta("request", 1);
        assert!(!tracker.handle_update(agent_chunk("stale"), &old_meta, &mut sb));
        assert!(
            tracker
                .sampling_attempt
                .as_ref()
                .is_some_and(|key| key.attempt == 2)
        );
    }

    #[test]
    fn discarded_late_chunk_cannot_change_stream_boundary_or_current_preview() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_sampling_attempt(
            "request".to_owned(),
            2,
            SamplingAttemptState::Started,
            &mut sb,
        );
        let mut current_meta = sampling_meta("request", 2);
        current_meta.stream_start_ms = Some(200);
        assert!(tracker.handle_update(agent_chunk("current"), &current_meta, &mut sb));
        assert_eq!(tracker.last_stream_start_ms, Some(200));

        tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Discarded,
            &mut sb,
        );
        let mut stale_meta = sampling_meta("request", 1);
        stale_meta.stream_start_ms = Some(999);
        assert!(!tracker.handle_update(agent_chunk("late stale"), &stale_meta, &mut sb));
        assert_eq!(tracker.last_stream_start_ms, Some(200));
        let RenderBlock::AgentMessage(message) = &sb.get(0).expect("current preview").block else {
            panic!("expected current agent message");
        };
        assert_eq!(message.text(), "current");
    }

    #[test]
    fn replace_sampling_preview_removes_only_its_attempt_entries() {
        use crate::scrollback::blocks::NoticeBlock;

        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let first = sampling_meta("request", 1);
        tracker.handle_sampling_attempt(
            "request".into(),
            1,
            SamplingAttemptState::Started,
            &mut sb,
        );
        assert!(tracker.handle_update(agent_chunk("attempt one"), &first, &mut sb));
        tracker.handle_sampling_attempt(
            "request".into(),
            1,
            SamplingAttemptState::Accepted,
            &mut sb,
        );

        let second = sampling_meta("request", 2);
        tracker.handle_sampling_attempt(
            "request".into(),
            2,
            SamplingAttemptState::Started,
            &mut sb,
        );
        assert!(tracker.handle_update(agent_chunk("stale attempt two"), &second, &mut sb));
        tracker.handle_update(
            tool_call("between-attempts", event_model::ToolKind::Read, "src/lib.rs"),
            &meta(),
            &mut sb,
        );
        sb.push_block(RenderBlock::Notice(NoticeBlock::new("independent notice")));

        let mut replacement = second;
        replacement.replace_sampling_preview = true;
        assert!(tracker.handle_update(agent_chunk("resynced attempt two"), &replacement, &mut sb,));

        let entries = sb
            .iter_entries()
            .map(|(_, entry)| &entry.block)
            .collect::<Vec<_>>();
        let agent_texts = entries
            .iter()
            .filter_map(|block| match block {
                RenderBlock::AgentMessage(message) => Some(message.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(agent_texts, vec!["attempt one", "resynced attempt two"]);
        assert!(
            entries.iter().any(|block| matches!(
                block,
                RenderBlock::ToolCall(crate::scrollback::blocks::tool::ToolCallBlock::Read(_))
            )),
            "the independent tool entry must survive preview replacement"
        );
        assert!(
            entries.iter().any(|block| matches!(
                block,
                RenderBlock::Notice(notice) if notice.text == "independent notice"
            )),
            "the independent notice must survive preview replacement"
        );
    }

    #[test]
    fn discarded_sampling_attempt_keeps_interleaved_tool_result_and_thought_late_chunk() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let old_meta = sampling_meta("request", 1);
        tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Started,
            &mut sb,
        );
        assert!(tracker.handle_update(thought_chunk("old reasoning"), &old_meta, &mut sb));
        tracker.handle_update(
            tool_call("stable-tool", event_model::ToolKind::Read, "src/main.rs"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(tool_update_completed("stable-tool"), &meta(), &mut sb);
        assert_eq!(sb.len(), 2);

        assert!(tracker.handle_sampling_attempt(
            "request".to_owned(),
            1,
            SamplingAttemptState::Discarded,
            &mut sb,
        ));
        assert_eq!(sb.len(), 1, "the canonical tool result must remain");
        assert!(matches!(
            sb.get(0).map(|entry| &entry.block),
            Some(RenderBlock::ToolCall(_))
        ));
        assert!(!tracker.handle_update(thought_chunk("late reasoning"), &old_meta, &mut sb));
        assert_eq!(sb.len(), 1, "late discarded reasoning must stay hidden");
    }
    #[test]
    fn pre_create_thinking_no_op_when_flag_off() {
        crate::appearance::cache::set_show_thinking_blocks(false);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.pre_create_thinking(&mut sb);
        assert_eq!(sb.len(), 0);
        assert!(tracker.current_thinking.is_none());
        crate::appearance::cache::set_show_thinking_blocks(true);
    }
    #[test]
    fn thought_chunk_dropped_when_flag_off() {
        crate::appearance::cache::set_show_thinking_blocks(false);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        assert!(!tracker.handle_update(thought_chunk("secret reasoning"), &meta(), &mut sb));
        assert_eq!(sb.len(), 0);
        assert!(tracker.current_thinking.is_none());
        crate::appearance::cache::set_show_thinking_blocks(true);
        assert!(tracker.handle_update(thought_chunk("visible now"), &meta(), &mut sb));
        assert_eq!(sb.len(), 1);
        assert!(tracker.current_thinking.is_some());
    }
    #[test]
    fn pre_create_thinking_creates_when_flag_on() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.pre_create_thinking(&mut sb);
        assert_eq!(sb.len(), 1);
        assert!(tracker.current_thinking.is_some());
    }
    #[test]
    fn thinking_then_agent_message() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("thinking..."), &meta(), &mut sb);
        assert_eq!(sb.len(), 1);
        tracker.handle_update(agent_chunk("Here's my answer"), &meta(), &mut sb);
        assert_eq!(sb.len(), 2);
        assert!(tracker.current_thinking.is_none());
    }
    #[test]
    fn replayed_thinking_uses_server_elapsed_not_local_zero() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let replay_meta = NotificationMeta {
            is_replay: true,
            stream_start_ms: Some(1_000_000),
            agent_timestamp_ms: Some(1_002_000),
            ..NotificationMeta::default()
        };
        tracker.handle_update(thought_chunk("pondering deeply"), &replay_meta, &mut sb);
        tracker.handle_update(agent_chunk("done"), &replay_meta, &mut sb);
        let entries = sb.entries_in_range(0..sb.len());
        let thinking = entries
            .iter()
            .find_map(|e| match &e.block {
                RenderBlock::Thinking(t) => Some(t),
                _ => None,
            })
            .expect("a thinking block should survive replay (non-empty content)");
        assert_eq!(
            thinking.elapsed_time_ms(),
            Some(2000),
            "replayed thinking must use server elapsed, not a ~0ms local-timer freeze"
        );
    }
    #[test]
    fn live_thinking_keeps_local_elapsed_timer() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("thinking live"), &meta(), &mut sb);
        let entries = sb.entries_in_range(0..sb.len());
        let thinking = entries
            .iter()
            .find_map(|e| match &e.block {
                RenderBlock::Thinking(t) => Some(t),
                _ => None,
            })
            .expect("a live thinking block should exist");
        assert!(
            thinking.elapsed_time_ms().is_some(),
            "live thinking must keep a local elapsed timer (started_at armed)"
        );
    }
    #[test]
    fn goal_read_result_finishes_running_row_before_turn_end() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("goal-call", event_model::ToolKind::Other, "get_goal"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
                event_model::ToolCallId::new("goal-call"),
                event_model::ToolCallUpdateFields::new()
                    .title(Some("Goal: read status".into()))
                    .raw_input(Some(serde_json::json!({ "variant": "GetGoal" }))),
            )),
            &meta(),
            &mut sb,
        );
        assert!(sb.has_running_entries());
        assert_eq!(tracker.pending_tools.len(), 1);
        let output = tools::types::output::ToolOutput::GetGoal(
            tools::implementations::grow_build::update_goal::GoalView {
                goal_id: "goal-1".into(),
                definition_revision: 1,
                objective: "objective".into(),
                status: "active".into(),
                token_budget: None,
                tokens_used: 100,
                usage_incomplete: false,
                elapsed_ms: 500,
                created_at: "now".into(),
                updated_at: "now".into(),
                status_message: None,
                completion_report: None,
            },
        );
        let completed = event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new("goal-call"),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::Completed))
                .raw_output(serde_json::to_value(&output).ok()),
        );
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(completed),
            &meta(),
            &mut sb,
        );
        assert!(tracker.pending_tools.is_empty());
        assert!(
            !sb.has_running_entries(),
            "tool timing ends without finish_turn or another model response"
        );
        assert_eq!(
            sb.len(),
            1,
            "complete the existing row without adding another"
        );
    }

    #[test]
    fn tool_call_lifecycle() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Read, "src/main.rs"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.pending_tools.len(), 1);
        tracker.handle_update(tool_update_completed("tc1"), &meta(), &mut sb);
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.pending_tools.len(), 0);
    }
    #[test]
    fn tool_call_already_completed() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call_completed("tc1", event_model::ToolKind::Read, "src/main.rs"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.pending_tools.len(), 0);
    }
    #[test]
    fn image_projection_marker_is_hidden_through_live_and_replay_tracker() {
        for marker in crate::scrollback::blocks::agent::IMAGE_PROJECTION_PLACEHOLDERS {
            for is_replay in [false, true] {
                let mut sb = ScrollbackState::new();
                let mut tracker = StreamUpdateTracker::new();
                let mut metadata = meta();
                metadata.is_replay = is_replay;
                for chunk in [&marker[..12], &marker[12..]] {
                    tracker.handle_update(agent_chunk(chunk), &metadata, &mut sb);
                    let id = tracker.current_agent_msg.unwrap();
                    let RenderBlock::AgentMessage(block) = &sb.get_by_id(id).unwrap().block else {
                        panic!("assistant block")
                    };
                    assert!(
                        block.text().is_empty(),
                        "no prefix flashes into the visible body"
                    );
                }
                let id = tracker.current_agent_msg.unwrap();
                // The child path can finalize blocks without clearing the tracker.
                sb.finish_all_running();
                let RenderBlock::AgentMessage(block) = &sb.get_by_id(id).unwrap().block else {
                    unreachable!()
                };
                assert!(block.is_empty());
                assert_eq!(block.copy_text(true), "");
                tracker.handle_update(agent_chunk(" Explanation."), &metadata, &mut sb);
                tracker.finish_turn(&mut sb);
                let RenderBlock::AgentMessage(block) = &sb.get_by_id(id).unwrap().block else {
                    unreachable!()
                };
                assert_eq!(block.text(), format!("{marker} Explanation."));
            }
        }
    }

    #[test]
    fn agent_msg_resets_after_tool() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(agent_chunk("Before tool"), &meta(), &mut sb);
        assert_eq!(sb.len(), 1);
        tracker.handle_update(
            tool_call_completed("tc1", event_model::ToolKind::Read, "file.rs"),
            &meta(),
            &mut sb,
        );
        assert!(tracker.current_agent_msg.is_none());
        tracker.handle_update(agent_chunk("After tool"), &meta(), &mut sb);
        assert_eq!(sb.len(), 3);
    }
    #[test]
    fn finish_turn_clears_state() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(agent_chunk("text"), &meta(), &mut sb);
        tracker.handle_update(thought_chunk("thinking"), &meta(), &mut sb);
        assert!(tracker.current_agent_msg.is_some());
        assert!(tracker.current_thinking.is_some());
        tracker.handle_update(tool_update_completed("tc-orphan"), &meta(), &mut sb);
        assert_eq!(tracker.orphan_updates.len(), 1);
        tracker.finish_turn(&mut sb);
        assert!(tracker.current_agent_msg.is_none());
        assert!(tracker.current_thinking.is_none());
        assert!(tracker.pending_tools.is_empty());
        assert!(
            tracker.orphan_updates.is_empty(),
            "orphaned tool-call updates are turn-scoped"
        );
        assert!(
            !sb.needs_animation(),
            "no entries should be running after finish_turn"
        );
    }
    #[test]
    fn user_message_replay() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(user_message("What is Rust?"), &meta(), &mut sb);
        assert_eq!(sb.len(), 1);
    }
    #[test]
    fn empty_chunks_ignored() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        assert!(!tracker.handle_update(agent_chunk(""), &meta(), &mut sb));
        assert!(!tracker.handle_update(thought_chunk(""), &meta(), &mut sb));
        assert_eq!(sb.len(), 0);
    }
    /// Regression test: two turns should create separate agent message entries.
    ///
    /// Previously, handle_user_message() didn't reset current_agent_msg,
    /// so the second turn's agent message chunks got appended to the first
    /// turn's entry, producing concatenated text.
    #[test]
    fn two_turns_separate_agent_messages() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(user_message("whats the current date"), &meta(), &mut sb);
        tracker.handle_update(thought_chunk("thinking about date..."), &meta(), &mut sb);
        tracker.handle_update(
            agent_chunk("The current date is February 8, 2026."),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(
            user_message("whats the weather in london"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(thought_chunk("thinking about weather..."), &meta(), &mut sb);
        tracker.handle_update(
            agent_chunk("I don't have access to weather data."),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 6, "Each turn should have its own entries");
        let entry2 = sb.get(2).expect("entry 2");
        let entry5 = sb.get(5).expect("entry 5");
        assert_ne!(
            entry2.id, entry5.id,
            "Agent messages from different turns must be separate entries"
        );
    }
    /// Regression test: user_message should reset tracking state.
    #[test]
    fn user_message_resets_tracking() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(agent_chunk("hello"), &meta(), &mut sb);
        assert!(tracker.current_agent_msg.is_some());
        tracker.handle_update(user_message("new question"), &meta(), &mut sb);
        assert!(
            tracker.current_agent_msg.is_none(),
            "user_message should reset current_agent_msg"
        );
        assert!(
            tracker.current_thinking.is_none(),
            "user_message should reset current_thinking"
        );
    }
    /// Test: two turns where finish_turn() is called between them
    /// (simulating send_prompt calling finish_turn before new turn).
    /// No echo user_message_chunk — just direct scrollback manipulation + tracker.
    #[test]
    fn two_turns_with_finish_turn_between() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        sb.push_block(RenderBlock::user_prompt("whats the date"));
        tracker.handle_update(thought_chunk("thinking..."), &meta(), &mut sb);
        tracker.handle_update(agent_chunk("Today is February 8, 2026."), &meta(), &mut sb);
        assert!(tracker.current_agent_msg.is_some());
        tracker.finish_turn(&mut sb);
        assert!(tracker.current_agent_msg.is_none());
        sb.push_block(RenderBlock::user_prompt("whats the weather"));
        tracker.handle_update(thought_chunk("thinking about weather..."), &meta(), &mut sb);
        tracker.handle_update(agent_chunk("I can't check weather."), &meta(), &mut sb);
        let agent_msg_count = (0..sb.len())
            .filter(|&i| matches!(sb.get(i).unwrap().block, RenderBlock::AgentMessage(_)))
            .count();
        assert_eq!(
            agent_msg_count, 2,
            "Must have 2 separate agent messages, got {}",
            agent_msg_count,
        );
    }
    /// Session replay creates user entries without any client-side adoption state.
    #[test]
    fn session_replay_creates_user_entries() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        assert!(tracker.handle_update(user_message("old question"), &meta(), &mut sb));
        assert_eq!(sb.len(), 1);
        tracker.handle_update(agent_chunk("old answer"), &meta(), &mut sb);
        assert!(tracker.handle_update(user_message("second question"), &meta(), &mut sb));
        assert_eq!(sb.len(), 3);
    }
    #[test]
    fn tool_update_before_tool_call_race() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        assert!(!tracker.handle_update(tool_update_completed("tc1"), &meta(), &mut sb));
        assert_eq!(sb.len(), 0);
        assert_eq!(tracker.orphan_updates.len(), 1);
        assert!(tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `echo hi`"),
            &meta(),
            &mut sb,
        ));
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.orphan_updates.len(), 0);
        assert_eq!(tracker.pending_tools.len(), 0);
    }
    #[test]
    fn tool_update_before_tool_call_preserves_kind() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(tool_update_completed("tc1"), &meta(), &mut sb);
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `ls`"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(_)) => {}
            other => panic!("Expected Execute block, got {:?}", other),
        }
    }
    #[test]
    fn tool_normal_order_still_works() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Read, "src/lib.rs"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.pending_tools.len(), 1);
        assert_eq!(tracker.orphan_updates.len(), 0);
        tracker.handle_update(tool_update_completed("tc1"), &meta(), &mut sb);
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.pending_tools.len(), 0);
    }
    /// Test thinking elapsed time computed from server timestamps.
    #[test]
    fn thinking_elapsed_from_server_timestamps() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let stream_start = 1700000000000i64;
        let make_meta = |agent_ts: i64| NotificationMeta {
            agent_timestamp_ms: Some(agent_ts),
            stream_start_ms: Some(stream_start),
            ..Default::default()
        };
        tracker.handle_update(
            thought_chunk("Let me think"),
            &make_meta(stream_start + 500),
            &mut sb,
        );
        assert_eq!(tracker.last_thinking_elapsed_ms, Some(500));
        tracker.handle_update(
            thought_chunk("...still thinking"),
            &make_meta(stream_start + 3200),
            &mut sb,
        );
        assert_eq!(tracker.last_thinking_elapsed_ms, Some(3200));
        tracker.handle_update(agent_chunk("Here's my answer"), &meta(), &mut sb);
        assert!(tracker.current_thinking.is_none());
        assert_eq!(tracker.last_thinking_elapsed_ms, None);
    }
    /// Test thinking elapsed is None when server doesn't send timestamps.
    #[test]
    fn thinking_elapsed_none_without_timestamps() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("thinking"), &meta(), &mut sb);
        assert_eq!(tracker.last_thinking_elapsed_ms, None);
        tracker.handle_update(agent_chunk("done"), &meta(), &mut sb);
        assert_eq!(tracker.last_thinking_elapsed_ms, None);
    }
    #[test]
    fn agent_message_uses_server_timestamp() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let ts_ms = 1700000000000i64;
        let replay_meta = NotificationMeta {
            agent_timestamp_ms: Some(ts_ms),
            is_replay: true,
            ..Default::default()
        };
        tracker.handle_update(agent_chunk("Hello"), &replay_meta, &mut sb);
        let entry = sb.get(0).unwrap();
        let created = entry.created_at.expect("entry should have created_at");
        let expected = utc_ms_to_local(ts_ms);
        assert_eq!(
            created.timestamp(),
            expected.timestamp(),
            "Agent message should use server timestamp, not Local::now()"
        );
    }
    #[test]
    fn user_message_uses_server_timestamp() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let ts_ms = 1700000000000i64;
        let replay_meta = NotificationMeta {
            turn_start_ms: Some(ts_ms),
            is_replay: true,
            ..Default::default()
        };
        tracker.handle_update(user_message("Hello user"), &replay_meta, &mut sb);
        let entry = sb.get(0).unwrap();
        let created = entry.created_at.expect("entry should have created_at");
        let expected = utc_ms_to_local(ts_ms);
        assert_eq!(
            created.timestamp(),
            expected.timestamp(),
            "User message should use server turn_start_ms timestamp"
        );
    }
    #[test]
    fn entry_falls_back_to_now_without_server_timestamp() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let before = chrono::Local::now();
        tracker.handle_update(agent_chunk("live message"), &meta(), &mut sb);
        let after = chrono::Local::now();
        let entry = sb.get(0).unwrap();
        let created = entry.created_at.expect("entry should have created_at");
        assert!(
            created >= before && created <= after,
            "Without server timestamp, should fall back to Local::now()"
        );
    }
    /// Helper: create a ToolCallUpdate with InProgress status and BashOutput raw_output.
    fn tool_update_in_progress(id: &str, output_bytes: &[u8]) -> event_model::SessionUpdate {
        use tools::types::output::{BashOutput, ToolOutput};
        let bash = BashOutput {
            output: output_bytes.to_vec(),
            output_for_prompt: String::new(),
            exit_code: 0,
            command: String::new(),
            truncated: false,
            signal: None,
            timed_out: false,
            description: None,
            current_dir: String::new(),
            output_file: String::new(),
            total_bytes: output_bytes.len(),
            output_delta: None,
            was_bare_echo: false,
        };
        event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(id)),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::InProgress))
                .raw_output(serde_json::to_value(ToolOutput::Bash(bash)).ok()),
        ))
    }
    /// Helper: create a completed ToolCallUpdate with BashOutput.
    fn tool_update_completed_bash(
        id: &str,
        output_bytes: &[u8],
        exit_code: i32,
    ) -> event_model::SessionUpdate {
        use tools::types::output::{BashOutput, ToolOutput};
        let status = if exit_code == 0 {
            event_model::ToolCallStatus::Completed
        } else {
            event_model::ToolCallStatus::Failed
        };
        let bash = BashOutput {
            output: output_bytes.to_vec(),
            output_for_prompt: String::new(),
            exit_code,
            command: "test".to_string(),
            truncated: false,
            signal: None,
            timed_out: false,
            description: None,
            current_dir: "/tmp".to_string(),
            output_file: String::new(),
            total_bytes: output_bytes.len(),
            output_delta: None,
            was_bare_echo: false,
        };
        event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(id)),
            event_model::ToolCallUpdateFields::new()
                .status(Some(status))
                .raw_output(serde_json::to_value(ToolOutput::Bash(bash)).ok()),
        ))
    }
    /// Helper: create a ToolCall with raw_input containing command + description.
    fn tool_call_execute_with_desc(
        id: &str,
        command: &str,
        description: &str,
    ) -> event_model::SessionUpdate {
        event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(
                event_model::ToolCallId::new(Arc::from(id)),
                format!("Execute `{}`", command),
            )
            .kind(event_model::ToolKind::Execute)
            .status(event_model::ToolCallStatus::Completed)
            .content(vec![])
            .raw_input(Some(serde_json::json!({
                "command": command,
                "description": description,
            })))
            .locations(vec![]),
        )
    }
    /// Streaming execute: InProgress updates push output to the block.
    #[test]
    fn streaming_execute_in_progress() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `cargo build`"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.pending_tools.len(), 1);
        let modified = tracker.handle_update(
            tool_update_in_progress("tc1", b"Compiling"),
            &meta(),
            &mut sb,
        );
        assert!(modified, "InProgress update should modify scrollback");
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(exec.output.as_deref(), Some("Compiling"));
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
        tracker.handle_update(
            tool_update_in_progress("tc1", b"Compiling crate v0.1.0\n  Finished"),
            &meta(),
            &mut sb,
        );
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(
                    exec.output.as_deref(),
                    Some("Compiling crate v0.1.0\n  Finished")
                );
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
        assert_eq!(tracker.pending_tools.len(), 1);
        assert!(sb.get(0).unwrap().is_running);
    }
    /// Streaming execute: completed update replaces block with final output.
    #[test]
    fn streaming_execute_completion() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `echo hello`"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(tool_update_in_progress("tc1", b"hello\n"), &meta(), &mut sb);
        tracker.handle_update(
            tool_update_completed_bash("tc1", b"hello\n", 0),
            &meta(),
            &mut sb,
        );
        assert_eq!(tracker.pending_tools.len(), 0);
        assert!(!sb.get(0).unwrap().is_running);
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(exec.output.as_deref(), Some("hello\n"));
                assert!(exec.error.is_none(), "exit code 0 = no error");
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
    }
    /// A completed execute call with plain-string output (local user bash
    /// projection) renders its ACP content instead of dropping it.
    #[test]
    fn completed_execute_renders_plain_content_output() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let id = "call_local_bash";
        tracker.handle_update(
            event_model::SessionUpdate::ToolCall(
                event_model::ToolCall::new(id, "bash")
                    .kind(event_model::ToolKind::Execute)
                    .status(event_model::ToolCallStatus::Pending)
                    .content(vec![])
                    .raw_input(Some(serde_json::json!({ "command": "printf hi" }))),
            ),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(
                event_model::ToolCallUpdate::new(
                    id,
                    event_model::ToolCallUpdateFields::new()
                        .status(Some(event_model::ToolCallStatus::Completed))
                        .raw_input(Some(serde_json::json!({ "command": "printf hi" })))
                        .content(Some(vec![event_model::ToolCallContent::from("hi\n")]))
                        .raw_output(Some(serde_json::Value::String("hi\n".into()))),
                ),
            ),
            &meta(),
            &mut sb,
        );
        match &sb.get(0).unwrap().block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(exec.output.as_deref(), Some("hi\n"));
                assert!(exec.error.is_none());
            }
            other => panic!("Expected Execute block, got {other:?}"),
        }
    }

    /// Streaming execute: failed command shows error.
    #[test]
    fn streaming_execute_failure() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `false`"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(tool_update_completed_bash("tc1", b"", 1), &meta(), &mut sb);
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert!(exec.error.is_some(), "non-zero exit should set error");
                assert!(
                    exec.error.as_deref().unwrap().contains("exit code 1"),
                    "error should mention exit code"
                );
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
    }
    /// Execute with description from raw_input.
    #[test]
    fn execute_with_description() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call_execute_with_desc("tc1", "cargo test", "Run the test suite"),
            &meta(),
            &mut sb,
        );
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(exec.command, "cargo test");
                assert_eq!(exec.description.as_deref(), Some("Run the test suite"));
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
    }
    /// InProgress update for non-execute tool is ignored.
    #[test]
    fn in_progress_update_ignored_for_non_execute() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Read, "src/main.rs"),
            &meta(),
            &mut sb,
        );
        let modified = tracker.handle_update(
            tool_update_in_progress("tc1", b"file content"),
            &meta(),
            &mut sb,
        );
        assert!(
            !modified,
            "InProgress with bash output should be ignored for Read blocks"
        );
    }
    /// Output is passed through without modification (no-color mode means
    /// the shell sends clean output without ANSI codes).
    #[test]
    fn streaming_execute_passes_output_through() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `ls`"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(
            tool_update_in_progress("tc1", b"green text"),
            &meta(),
            &mut sb,
        );
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(
                    exec.output.as_deref(),
                    Some("green text"),
                    "Output should be passed through as-is"
                );
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
    }
    /// Verify ToolOutput::Bash round-trips through serde_json::Value correctly.
    /// This mimics the exact path: streaming_local_terminal serializes with
    /// serde_json::to_value(ToolOutput::Bash(...)), and tracker deserializes with
    /// serde_json::from_value::<ToolOutput>(...).
    #[test]
    fn tool_output_bash_serde_roundtrip() {
        use tools::types::output::{BashOutput, ToolOutput};
        let bash = BashOutput {
            output: b"hello world\n".to_vec(),
            output_for_prompt: String::new(),
            exit_code: 0,
            command: "echo hello".to_string(),
            truncated: false,
            signal: None,
            timed_out: false,
            description: None,
            current_dir: "/tmp".to_string(),
            output_file: String::new(),
            total_bytes: 12,
            output_delta: None,
            was_bare_echo: false,
        };
        let value = serde_json::to_value(ToolOutput::Bash(bash)).unwrap();
        assert_eq!(
            value.get("type").and_then(|v| v.as_str()),
            Some("Bash"),
            "ToolOutput should serialize with type tag"
        );
        assert!(value.get("output").is_some(), "Should have output field");
        let deserialized: ToolOutput = serde_json::from_value(value).unwrap();
        match deserialized {
            ToolOutput::Bash(bash) => {
                assert_eq!(bash.output, b"hello world\n");
                assert_eq!(bash.command, "echo hello");
            }
            _ => panic!("Expected ToolOutput::Bash"),
        }
    }
    /// End-to-end test mimicking the exact production notification sequence:
    /// 1. ToolCall (Pending) with raw_input containing BashTool
    /// 2. InProgress ToolCallUpdate with raw_output containing ToolOutput::Bash
    ///    (sent by notification_bridge from LocalTerminalBackend)
    /// 3. Completed ToolCallUpdate with raw_output containing final ToolOutput::Bash
    /// 4. Second Completed ToolCallUpdate (from acp_session completion handler)
    #[test]
    fn production_execute_sequence() {
        use serde_json::json;
        use tools::types::output::{BashOutput, ToolOutput};
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let tc_id = "call_abc123";
        let tc = event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(
                event_model::ToolCallId::new(Arc::from(tc_id)),
                "Execute `python tmp/test.py`".to_string(),
            )
            .kind(event_model::ToolKind::Execute)
            .status(event_model::ToolCallStatus::Pending)
            .content(vec![event_model::ToolCallContent::from(event_model::ContentBlock::Text(
                event_model::TextContent::new("Running Python script".to_string()),
            ))])
            .raw_input(Some(json!({
                "command": "python tmp/test.py",
                "description": "Running Python script"
            })))
            .locations(vec![]),
        );
        tracker.handle_update(tc, &meta(), &mut sb);
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.pending_tools.len(), 1);
        let bash_output = ToolOutput::Bash(BashOutput {
            output_for_prompt: String::new(),
            output: b"Step 1: loading...\n".to_vec(),
            exit_code: 0,
            command: "python tmp/test.py".to_string(),
            truncated: false,
            signal: None,
            timed_out: false,
            description: None,
            current_dir: "/tmp".to_string(),
            output_file: String::new(),
            total_bytes: 19,
            output_delta: None,
            was_bare_echo: false,
        });
        let in_progress = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(tc_id)),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::InProgress))
                .content(Some(vec![event_model::ToolCallContent::from(
                    event_model::ContentBlock::Text(event_model::TextContent::new(
                        "Step 1: loading...\n".to_string(),
                    )),
                )]))
                .raw_output(serde_json::to_value(&bash_output).ok()),
        ));
        let modified = tracker.handle_update(in_progress, &meta(), &mut sb);
        assert!(modified, "InProgress should trigger redraw");
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(
                    exec.output.as_deref(),
                    Some("Step 1: loading...\n"),
                    "Streaming output should be set"
                );
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
        let bash_output2 = ToolOutput::Bash(BashOutput {
            output_for_prompt: String::new(),
            output: b"Step 1: loading...\nStep 2: processing...\n".to_vec(),
            exit_code: 0,
            command: "python tmp/test.py".to_string(),
            truncated: false,
            signal: None,
            timed_out: false,
            description: None,
            current_dir: "/tmp".to_string(),
            output_file: String::new(),
            total_bytes: 40,
            output_delta: None,
            was_bare_echo: false,
        });
        let in_progress2 = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(tc_id)),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::InProgress))
                .raw_output(serde_json::to_value(&bash_output2).ok()),
        ));
        tracker.handle_update(in_progress2, &meta(), &mut sb);
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(
                    exec.output.as_deref(),
                    Some("Step 1: loading...\nStep 2: processing...\n"),
                    "Output should be replaced with full buffer"
                );
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
        let final_bash = ToolOutput::Bash(BashOutput {
            output_for_prompt: String::new(),
            output: b"Step 1: loading...\nStep 2: processing...\nDone!\n".to_vec(),
            exit_code: 0,
            command: "python tmp/test.py".to_string(),
            truncated: false,
            signal: None,
            timed_out: false,
            description: None,
            current_dir: "/tmp".to_string(),
            output_file: String::new(),
            total_bytes: 46,
            output_delta: None,
            was_bare_echo: false,
        });
        let completed = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(tc_id)),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::Completed))
                .raw_output(serde_json::to_value(&final_bash).ok()),
        ));
        tracker.handle_update(completed, &meta(), &mut sb);
        assert_eq!(tracker.pending_tools.len(), 0);
        let entry = sb.get(0).unwrap();
        assert!(!entry.is_running, "Should be marked as not running");
        match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert!(exec.output.is_some(), "Final block should have output");
                let output = exec.output.as_deref().unwrap();
                assert!(
                    output.contains("Done!"),
                    "Should contain final output, got: {output}"
                );
            }
            other => panic!("Expected Execute block, got {:?}", other),
        }
    }
    #[test]
    fn utf8_decoder_ascii_passthrough() {
        let mut dec = Utf8Decoder::default();
        assert_eq!(dec.decode(b"hello"), "hello");
        assert!(dec.buffer.is_empty());
    }
    #[test]
    fn utf8_decoder_complete_multibyte() {
        let mut dec = Utf8Decoder::default();
        assert_eq!(dec.decode("café".as_bytes()), "café");
        assert!(dec.buffer.is_empty());
    }
    #[test]
    fn utf8_decoder_split_2byte_char() {
        let mut dec = Utf8Decoder::default();
        assert_eq!(dec.decode(&[b'c', b'a', b'f', 0xC3]), "caf");
        assert_eq!(dec.buffer, &[0xC3]);
        assert_eq!(dec.decode(&[0xA9]), "é");
        assert!(dec.buffer.is_empty());
    }
    #[test]
    fn utf8_decoder_split_3byte_char() {
        let mut dec = Utf8Decoder::default();
        assert_eq!(dec.decode(&[0xE2]), "");
        assert_eq!(dec.buffer, &[0xE2]);
        assert_eq!(dec.decode(&[0x9C]), "");
        assert_eq!(dec.buffer, &[0xE2, 0x9C]);
        assert_eq!(dec.decode(&[0x93, b'!']), "✓!");
        assert!(dec.buffer.is_empty());
    }
    #[test]
    fn utf8_decoder_split_4byte_char() {
        let mut dec = Utf8Decoder::default();
        assert_eq!(dec.decode(&[0xF0, 0x9F]), "");
        assert_eq!(dec.buffer, &[0xF0, 0x9F]);
        assert_eq!(dec.decode(&[0xA6, 0x80]), "🦀");
        assert!(dec.buffer.is_empty());
    }
    #[test]
    fn utf8_decoder_genuinely_invalid_byte() {
        let mut dec = Utf8Decoder::default();
        let result = dec.decode(&[b'a', 0xFF, b'b']);
        assert_eq!(result, "a\u{FFFD}b");
        assert!(dec.buffer.is_empty());
    }
    #[test]
    fn utf8_decoder_multiple_feeds() {
        let mut dec = Utf8Decoder::default();
        assert_eq!(dec.decode(b"line1\n"), "line1\n");
        assert_eq!(dec.decode(b"line2\n"), "line2\n");
        assert_eq!(dec.decode("héllo\n".as_bytes()), "héllo\n");
        assert!(dec.buffer.is_empty());
    }
    /// Reproduce the exact ACP message flow for a grep search tool call:
    /// 1. ToolCall with kind=Other, title="grep" (initial, no metadata)
    /// 2. ToolCallUpdate in-progress with kind=search, title="fn main", rawInput
    /// 3. ToolCallUpdate completed with rawOutput containing GrepSearchOutput
    ///
    /// This was broken: kind from in-progress update was lost, so the completed
    /// block rendered as "Other" with no search results.
    #[test]
    fn test_search_tool_call_flow() {
        use tools::types::output::{GrepFileMatch, GrepLineMatch, GrepSearchOutput};
        let mut tracker = StreamUpdateTracker::new();
        let mut scrollback = ScrollbackState::new();
        let tc_id: Arc<str> = Arc::from("toolu_search_001");
        let tool_call = event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(event_model::ToolCallId::new(tc_id.clone()), "grep".to_string())
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Pending),
        );
        tracker.handle_update(tool_call, &meta(), &mut scrollback);
        assert_eq!(scrollback.len(), 1);
        let in_progress = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(tc_id.clone()),
            event_model::ToolCallUpdateFields::new()
                .kind(Some(event_model::ToolKind::Search))
                .title(Some("fn main".to_string()))
                .raw_input(Some(serde_json::json!({
                    "variant": "Grep",
                    "pattern": "fn main",
                    "path": "src/",
                }))),
        ));
        tracker.handle_update(in_progress, &meta(), &mut scrollback);
        assert_eq!(scrollback.len(), 1, "should still be 1 entry");
        let entry = scrollback.get(0).expect("entry exists");
        assert!(
            matches!(
                &entry.block,
                RenderBlock::ToolCall(ToolCallBlock::Search(_))
            ),
            "block should be Search after in-progress update, got: {:?}",
            std::mem::discriminant(&entry.block)
        );
        let grep_output = GrepSearchOutput {
            stdout: vec![],
            stderr: vec![],
            exit_code: 0,
            match_count: 1,
            file_matches: vec![GrepFileMatch {
                path: "/Users/alice/dev/rust/foo/src/main.rs".to_string(),
                matches: vec![GrepLineMatch {
                    line_number: 54,
                    content: "fn main() -> Result<()> {".to_string(),
                }],
            }],
        };
        let completed = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(tc_id.clone()),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::Completed))
                .content(Some(vec![event_model::ToolCallContent::Content(
                    event_model::Content::new(event_model::ContentBlock::Text(event_model::TextContent::new(
                        "found 1 matches".to_string(),
                    ))),
                )]))
                .raw_output(serde_json::to_value(ToolOutput::GrepSearch(grep_output)).ok()),
        ));
        tracker.handle_update(completed, &meta(), &mut scrollback);
        assert_eq!(scrollback.len(), 1, "should still be 1 entry");
        let entry = scrollback.get(0).expect("entry exists");
        if let RenderBlock::ToolCall(ToolCallBlock::Search(search)) = &entry.block {
            assert_eq!(search.pattern, "fn main");
            assert_eq!(search.match_count, 1);
            assert_eq!(search.file_matches.len(), 1);
            assert_eq!(
                search.file_matches[0].path,
                "/Users/alice/dev/rust/foo/src/main.rs"
            );
            assert_eq!(search.file_matches[0].matches.len(), 1);
            assert_eq!(search.file_matches[0].matches[0].line_number, 54);
            assert_eq!(
                search.file_matches[0].matches[0].content,
                "fn main() -> Result<()> {"
            );
        } else {
            panic!(
                "Expected Search block after completion, got: {:?}",
                std::mem::discriminant(&entry.block)
            );
        }
    }
    /// ScrollbackState with an explicit `expanded_by_default` shape override.
    fn edit_config_scrollback(expanded_by_default: bool) -> ScrollbackState {
        use crate::appearance::AppearanceConfig;
        let mut sb = ScrollbackState::new();
        let mut appearance = AppearanceConfig::default();
        appearance.scrollback.blocks.edit.expanded_by_default = expanded_by_default;
        sb.set_appearance(appearance);
        sb
    }
    /// ToolCall(Pending) with kind=Other (shell currently sends this).
    fn pending_other_tool_call(tc_id: &Arc<str>) -> event_model::SessionUpdate {
        event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(
                event_model::ToolCallId::new(tc_id.clone()),
                "search_replace".to_string(),
            )
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Pending)
            .content(vec![])
            .locations(vec![]),
        )
    }
    /// Regression test for #199720 follow-up: when an Other(Pending) entry is
    /// upgraded in-place to an Edit block, the entry's `display_mode` must be
    /// reset to the materialize policy's default — Collapsed by default,
    /// Expanded when `expanded_by_default` is set — rather than left at
    /// Other's default.
    ///
    /// Also covers the fast-path Pending→Completed (no in-progress refinement)
    /// where Edit's `finished_display_mode()` returns `None` and `finish_running`
    /// would otherwise leave a stale mode in place.
    #[test]
    fn edit_tool_upgrade_resets_display_mode_to_default() {
        use crate::scrollback::types::DisplayMode;
        /// Drive Pending(Other) → InProgress(Edit) → Completed and return the
        /// display mode observed after the InProgress upgrade and after
        /// completion.
        fn upgrade_path(tc: &str, expanded_by_default: bool) -> (DisplayMode, DisplayMode) {
            let mut tracker = StreamUpdateTracker::new();
            let mut sb = edit_config_scrollback(expanded_by_default);
            let tc_id: Arc<str> = Arc::from(tc);
            tracker.handle_update(pending_other_tool_call(&tc_id), &meta(), &mut sb);
            assert_eq!(sb.len(), 1);
            assert_eq!(sb.get(0).unwrap().display_mode, DisplayMode::Collapsed);
            let in_progress = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
                event_model::ToolCallId::new(tc_id.clone()),
                event_model::ToolCallUpdateFields::new()
                    .kind(Some(event_model::ToolKind::Edit))
                    .title(Some("foo.rs".to_string()))
                    .raw_input(Some(serde_json::json!({ "file_path": "foo.rs" }))),
            ));
            tracker.handle_update(in_progress, &meta(), &mut sb);
            let entry = sb.get(0).expect("entry exists");
            assert!(
                matches!(&entry.block, RenderBlock::ToolCall(ToolCallBlock::Edit(_))),
                "block should be upgraded to Edit after in-progress refinement"
            );
            let after_upgrade = entry.display_mode;
            tracker.handle_update(tool_update_completed(&tc_id), &meta(), &mut sb);
            (after_upgrade, sb.get(0).unwrap().display_mode)
        }
        /// Drive the fast path Pending(Other) → Completed(Edit) with no
        /// in-progress refinement and return the final display mode.
        fn fast_path(tc: &str, expanded_by_default: bool) -> DisplayMode {
            let mut tracker = StreamUpdateTracker::new();
            let mut sb = edit_config_scrollback(expanded_by_default);
            let tc_id: Arc<str> = Arc::from(tc);
            tracker.handle_update(pending_other_tool_call(&tc_id), &meta(), &mut sb);
            assert_eq!(sb.get(0).unwrap().display_mode, DisplayMode::Collapsed);
            let completed = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
                event_model::ToolCallId::new(tc_id.clone()),
                event_model::ToolCallUpdateFields::new()
                    .kind(Some(event_model::ToolKind::Edit))
                    .title(Some("foo.rs".to_string()))
                    .raw_input(Some(serde_json::json!({ "file_path": "foo.rs" })))
                    .status(Some(event_model::ToolCallStatus::Completed)),
            ));
            tracker.handle_update(completed, &meta(), &mut sb);
            let entry = sb.get(0).expect("entry exists");
            assert!(
                matches!(&entry.block, RenderBlock::ToolCall(ToolCallBlock::Edit(_))),
                "block should be Edit after fast Pending→Completed"
            );
            entry.display_mode
        }
        let (upgraded, completed) = upgrade_path("toolu_edit_001", false);
        assert_eq!(
            upgraded,
            DisplayMode::Collapsed,
            "collapse shape: Edit upgrade stays Collapsed"
        );
        assert_eq!(
            completed,
            DisplayMode::Collapsed,
            "collapse shape: successful Edit remains Collapsed after completion"
        );
        assert_eq!(
            fast_path("toolu_edit_002", false),
            DisplayMode::Collapsed,
            "collapse shape: fast Pending→Completed Edit ends up Collapsed"
        );
        let (upgraded, completed) = upgrade_path("toolu_edit_003", true);
        assert_eq!(
            upgraded,
            DisplayMode::Expanded,
            "config on: display_mode must be reset to Expanded on upgrade, \
             not left at Other's default (Collapsed)"
        );
        assert_eq!(
            completed,
            DisplayMode::Expanded,
            "config on: successful Edit remains Expanded after completion"
        );
        assert_eq!(
            fast_path("toolu_edit_004", true),
            DisplayMode::Expanded,
            "config on: fast Pending→Completed Edit must end up Expanded"
        );
    }
    /// A manual expand of the collapsed one-liner must survive completion:
    /// once the entry is an Edit, the Edit-to-Edit completion swap preserves
    /// the current mode instead of snapping back to the configured default
    /// (no `respect_manual_folds` pinning required).
    #[test]
    fn edit_manual_expand_survives_completion() {
        use crate::scrollback::types::DisplayMode;
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = edit_config_scrollback(false);
        let tc_id: Arc<str> = Arc::from("toolu_edit_gesture");
        tracker.handle_update(pending_other_tool_call(&tc_id), &meta(), &mut sb);
        let in_progress = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(tc_id.clone()),
            event_model::ToolCallUpdateFields::new()
                .kind(Some(event_model::ToolKind::Edit))
                .title(Some("foo.rs".to_string()))
                .raw_input(Some(serde_json::json!({ "file_path": "foo.rs" })))
                .content(Some(vec![event_model::ToolCallContent::Diff(
                    event_model::Diff::new("foo.rs", "let x = 2;\n".to_string())
                        .old_text(Some("let x = 1;\n".to_string())),
                )])),
        ));
        tracker.handle_update(in_progress, &meta(), &mut sb);
        assert_eq!(sb.get(0).unwrap().display_mode, DisplayMode::Collapsed);
        sb.get_by_id_mut(sb.get(0).unwrap().id)
            .unwrap()
            .set_display_mode(DisplayMode::Expanded);
        tracker.handle_update(tool_update_completed(&tc_id), &meta(), &mut sb);
        assert_eq!(
            sb.get(0).unwrap().display_mode,
            DisplayMode::Expanded,
            "completion must not snap a user-expanded Edit back to Collapsed"
        );
    }
    /// Multi-file (apply_patch shape: several Diff items) and title-fallback
    /// Edits can't be summarized by the one-liner: they materialize Expanded
    /// with the summary marked untrusted, config-independent. Each case
    /// isolates one untrusted signal.
    #[test]
    fn multi_diff_and_title_fallback_edits_default_expanded() {
        use crate::scrollback::types::DisplayMode;
        let diff = |path: &str, old: &str, new: &str| {
            event_model::ToolCallContent::Diff(
                event_model::Diff::new(path, new.to_string()).old_text(Some(old.to_string())),
            )
        };
        let assert_untrusted_expanded = |tc: event_model::ToolCall, label: &str| {
            let mut tracker = StreamUpdateTracker::new();
            let mut sb = edit_config_scrollback(false);
            tracker.handle_update(event_model::SessionUpdate::ToolCall(tc), &meta(), &mut sb);
            let entry = sb.get(0).expect("entry exists");
            let RenderBlock::ToolCall(ToolCallBlock::Edit(edit)) = &entry.block else {
                panic!("{label}: expected Edit block, got {:?}", entry.block);
            };
            assert!(edit.summary_untrusted, "{label}: summary must be untrusted");
            assert_eq!(
                entry.display_mode,
                DisplayMode::Expanded,
                "{label}: untrusted summaries must not collapse to the one-liner"
            );
        };
        assert_untrusted_expanded(
            event_model::ToolCall::new(
                event_model::ToolCallId::new(Arc::from("toolu_multi_diff")),
                "Apply patch".to_string(),
            )
            .kind(event_model::ToolKind::Edit)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({ "file_path": "a.rs" })))
            .content(vec![
                diff("a.rs", "a1\n", "a2\n"),
                diff("b.rs", "b1\n", "b2\n"),
            ])
            .locations(vec![]),
            "multi_diff",
        );
        assert_untrusted_expanded(
            event_model::ToolCall::new(
                event_model::ToolCallId::new(Arc::from("toolu_title_fallback")),
                "Apply patch".to_string(),
            )
            .kind(event_model::ToolKind::Edit)
            .status(event_model::ToolCallStatus::Completed)
            .content(vec![diff("a.rs", "a1\n", "a2\n")])
            .locations(vec![]),
            "title_fallback",
        );
    }
    /// ToolCall(Pending) start for a search_replace edit.
    fn edit_tool_start(id: &str) -> event_model::SessionUpdate {
        tool_call(id, event_model::ToolKind::Edit, "search_replace")
    }
    /// Diff content replacing one line at `line`, so each scripted edit
    /// yields exactly one `+1/-1` hunk at a distinct position.
    fn edit_diff_content(path: &str, line: usize) -> event_model::ToolCallContent {
        event_model::ToolCallContent::Diff(
            event_model::Diff::new(path, format!("new_{line}"))
                .old_text(Some(format!("old_{line}")))
                .meta(
                    serde_json::json!({ "old_line": line, "new_line": line })
                        .as_object()
                        .cloned(),
                ),
        )
    }
    /// Completed update carrying the edit's file_path and one-hunk diff.
    fn edit_tool_complete(id: &str, path: &str, line: usize) -> event_model::SessionUpdate {
        event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(id)),
            event_model::ToolCallUpdateFields::new()
                .kind(Some(event_model::ToolKind::Edit))
                .title(Some(path.to_string()))
                .raw_input(Some(serde_json::json!({ "file_path": path })))
                .content(Some(vec![edit_diff_content(path, line)]))
                .status(Some(event_model::ToolCallStatus::Completed)),
        ))
    }
    /// Full Pending → Completed lifecycle for one scripted edit.
    fn run_edit(
        tracker: &mut StreamUpdateTracker,
        sb: &mut ScrollbackState,
        id: &str,
        path: &str,
        line: usize,
    ) {
        tracker.handle_update(edit_tool_start(id), &meta(), sb);
        tracker.handle_update(edit_tool_complete(id, path, line), &meta(), sb);
    }
    /// Pre-completed ToolCall (replay / session-load shape) with the same
    /// one-hunk diff as [`edit_tool_complete`].
    fn edit_tool_precompleted(id: &str, path: &str, line: usize) -> event_model::SessionUpdate {
        event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from(id)), path.to_string())
                .kind(event_model::ToolKind::Edit)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({ "file_path": path })))
                .content(vec![edit_diff_content(path, line)])
                .locations(vec![]),
        )
    }
    fn edit_block_at(sb: &ScrollbackState, idx: usize) -> &EditToolCallBlock {
        match &sb.get(idx).expect("entry at index").block {
            RenderBlock::ToolCall(ToolCallBlock::Edit(edit)) => edit,
            other => panic!("expected Edit block at {idx}, got {other:?}"),
        }
    }
    /// Positions of the edited lines, one per hunk, in hunk order.
    fn hunk_lines(edit: &EditToolCallBlock) -> Vec<usize> {
        edit.hunks
            .iter()
            .map(|h| {
                h.iter()
                    .find(|l| l.tag == similar::ChangeTag::Insert)
                    .expect("insert line")
                    .ln
            })
            .collect()
    }
    #[test]
    fn adjacent_same_file_edits_coalesce() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            run_edit(&mut tracker, &mut sb, "e1", "foo.rs", 5);
            run_edit(&mut tracker, &mut sb, "e2", "foo.rs", 40);
            assert_eq!(sb.len(), 1, "two adjacent edits must merge into one entry");
            let edit = edit_block_at(&sb, 0);
            assert_eq!(edit.hunks.len(), 2);
            assert_eq!(edit.edit_count, 2);
            assert_eq!(hunk_lines(edit), vec![5, 40], "hunks keep scrollback order");
            let inserts: usize = edit
                .hunks
                .iter()
                .flatten()
                .filter(|l| l.tag == similar::ChangeTag::Insert)
                .count();
            assert_eq!(inserts, 2);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn overlapping_adjacent_edits_stitch_into_single_hunk() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            for (i, line) in (5..=9).enumerate() {
                run_edit(&mut tracker, &mut sb, &format!("e{i}"), "foo.rs", line);
            }
            assert_eq!(sb.len(), 1);
            let edit = edit_block_at(&sb, 0);
            assert_eq!(edit.hunks.len(), 1, "contiguous hunks stitch into one");
            assert_eq!(
                edit.edit_count, 5,
                "the (N edits) fallback counts merged calls, not stitched hunks"
            );
            let rows: Vec<(similar::ChangeTag, usize)> =
                edit.hunks[0].iter().map(|l| (l.tag, l.ln)).collect();
            let expected: Vec<(similar::ChangeTag, usize)> = (5..=9)
                .flat_map(|ln| {
                    [
                        (similar::ChangeTag::Delete, ln),
                        (similar::ChangeTag::Insert, ln),
                    ]
                })
                .collect();
            assert_eq!(rows, expected);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn three_sequential_edits_chain_into_one() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            run_edit(&mut tracker, &mut sb, "e1", "foo.rs", 5);
            run_edit(&mut tracker, &mut sb, "e2", "foo.rs", 20);
            run_edit(&mut tracker, &mut sb, "e3", "foo.rs", 40);
            assert_eq!(sb.len(), 1);
            let edit = edit_block_at(&sb, 0);
            assert_eq!(edit.hunks.len(), 3);
            assert_eq!(hunk_lines(edit), vec![5, 20, 40]);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn different_files_do_not_coalesce() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            run_edit(&mut tracker, &mut sb, "e1", "foo.rs", 5);
            run_edit(&mut tracker, &mut sb, "e2", "bar.rs", 5);
            assert_eq!(sb.len(), 2, "edits to different files stay separate");
        })
        .join()
        .unwrap();
    }
    #[test]
    fn intervening_entry_breaks_coalesce_run() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            run_edit(&mut tracker, &mut sb, "e1", "foo.rs", 5);
            tracker.handle_update(agent_chunk("first edit done"), &meta(), &mut sb);
            run_edit(&mut tracker, &mut sb, "e2", "foo.rs", 40);
            assert_eq!(
                sb.len(),
                3,
                "a visible entry between edits blocks the merge"
            );
            assert_eq!(edit_block_at(&sb, 0).hunks.len(), 1);
            assert_eq!(edit_block_at(&sb, 2).hunks.len(), 1);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn parallel_out_of_order_completion_coalesces() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            tracker.handle_update(edit_tool_start("e1"), &meta(), &mut sb);
            tracker.handle_update(edit_tool_start("e2"), &meta(), &mut sb);
            tracker.handle_update(edit_tool_complete("e2", "foo.rs", 40), &meta(), &mut sb);
            assert_eq!(sb.len(), 2, "no merge while the earlier call still runs");
            tracker.handle_update(edit_tool_complete("e1", "foo.rs", 5), &meta(), &mut sb);
            assert_eq!(sb.len(), 1, "forward check merges once the earlier lands");
            let edit = edit_block_at(&sb, 0);
            assert_eq!(
                hunk_lines(edit),
                vec![5, 40],
                "push order, not completion order"
            );
        })
        .join()
        .unwrap();
    }
    #[test]
    fn errored_edit_does_not_coalesce() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            run_edit(&mut tracker, &mut sb, "e1", "foo.rs", 5);
            tracker.handle_update(edit_tool_start("e2"), &meta(), &mut sb);
            tracker.handle_update(
                event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
                    event_model::ToolCallId::new(Arc::from("e2")),
                    event_model::ToolCallUpdateFields::new()
                        .kind(Some(event_model::ToolKind::Edit))
                        .raw_input(Some(serde_json::json!({ "file_path": "foo.rs" })))
                        .status(Some(event_model::ToolCallStatus::Failed)),
                )),
                &meta(),
                &mut sb,
            );
            assert_eq!(sb.len(), 2, "a failed edit never merges");
            assert!(edit_block_at(&sb, 1).error.is_some());
        })
        .join()
        .unwrap();
    }
    #[test]
    fn committed_edit_does_not_coalesce() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            run_edit(&mut tracker, &mut sb, "e1", "foo.rs", 5);
            sb.mark_committed(0);
            run_edit(&mut tracker, &mut sb, "e2", "foo.rs", 40);
            assert_eq!(sb.len(), 2, "a committed row never merges");
            assert_eq!(edit_block_at(&sb, 0).hunks.len(), 1);
            assert_eq!(edit_block_at(&sb, 1).hunks.len(), 1);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn untrusted_summary_edit_does_not_coalesce() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            run_edit(&mut tracker, &mut sb, "e1", "foo.rs", 5);
            let multi_diff =
                event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("e2")), "foo.rs".to_string())
                    .kind(event_model::ToolKind::Edit)
                    .status(event_model::ToolCallStatus::Completed)
                    .raw_input(Some(serde_json::json!({ "file_path": "foo.rs" })))
                    .content(vec![
                        edit_diff_content("foo.rs", 40),
                        edit_diff_content("bar.rs", 7),
                    ])
                    .locations(vec![]);
            tracker.handle_update(event_model::SessionUpdate::ToolCall(multi_diff), &meta(), &mut sb);
            assert_eq!(sb.len(), 2, "an untrusted summary never merges");
            assert!(edit_block_at(&sb, 1).summary_untrusted);
        })
        .join()
        .unwrap();
    }
    #[test]
    fn replay_precompleted_edits_coalesce_without_hl_queue() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            let replay = NotificationMeta {
                is_replay: true,
                ..Default::default()
            };
            tracker.handle_update(edit_tool_precompleted("e1", "foo.rs", 5), &replay, &mut sb);
            tracker.handle_update(edit_tool_precompleted("e2", "foo.rs", 40), &replay, &mut sb);
            assert_eq!(sb.len(), 1, "replayed adjacent edits merge like live ones");
            assert_eq!(hunk_lines(edit_block_at(&sb, 0)), vec![5, 40]);
            assert!(
                tracker.take_pending_edit_hl().is_empty(),
                "replay never queues full-file HL"
            );
        })
        .join()
        .unwrap();
    }
    #[test]
    fn coalesce_repoints_pending_edit_hl_to_survivor() {
        std::thread::spawn(|| {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            run_edit(&mut tracker, &mut sb, "e1", "foo.rs", 5);
            run_edit(&mut tracker, &mut sb, "e2", "foo.rs", 40);
            let survivor = sb.get(0).unwrap().id;
            assert_eq!(
                tracker.take_pending_edit_hl(),
                vec![survivor],
                "HL queue holds the survivor exactly once, never the removed id"
            );
        })
        .join()
        .unwrap();
    }
    fn scrollback_with_respect_manual_folds() -> ScrollbackState {
        use crate::appearance::AppearanceConfig;
        let mut sb = ScrollbackState::new();
        let mut appearance = AppearanceConfig::default();
        appearance.scrollback.scroll.respect_manual_folds = true;
        sb.set_appearance(appearance);
        sb
    }
    #[test]
    fn pinned_thinking_keeps_user_mode_across_finish_triggers() {
        use crate::scrollback::types::DisplayMode;
        crate::appearance::cache::set_show_thinking_blocks(true);
        let setup = || {
            let mut sb = scrollback_with_respect_manual_folds();
            let mut tracker = StreamUpdateTracker::new();
            tracker.handle_update(thought_chunk("deep thought"), &meta(), &mut sb);
            sb.prepare_layout(80, 40);
            sb.set_selected(Some(0));
            sb.expand_selected();
            let entry = sb.get(0).unwrap();
            assert!(entry.display_mode_pinned, "manual expand pins the entry");
            assert_eq!(entry.display_mode, DisplayMode::Expanded);
            (tracker, sb)
        };
        let assert_kept = |sb: &ScrollbackState, trigger: &str| {
            let entry = sb.get(0).unwrap();
            assert!(!entry.is_running, "{trigger}: thinking finished");
            assert_eq!(
                entry.display_mode,
                DisplayMode::Expanded,
                "{trigger}: pinned thinking must keep the user's mode"
            );
        };
        let (mut tracker, mut sb) = setup();
        tracker.handle_update(agent_chunk("answer"), &meta(), &mut sb);
        assert_kept(&sb, "agent chunk");
        let (mut tracker, mut sb) = setup();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Read, "src/main.rs"),
            &meta(),
            &mut sb,
        );
        assert_kept(&sb, "tool call");
        let (mut tracker, mut sb) = setup();
        tracker.finish_turn(&mut sb);
        assert_kept(&sb, "finish_turn");
        let mut sb = scrollback_with_respect_manual_folds();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("deep thought"), &meta_stream(1000), &mut sb);
        sb.prepare_layout(80, 40);
        sb.set_selected(Some(0));
        sb.expand_selected();
        tracker.handle_update(thought_chunk("new stream"), &meta_stream(2000), &mut sb);
        assert_kept(&sb, "stream restart");
        let mut sb = scrollback_with_respect_manual_folds();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("deep thought"), &meta(), &mut sb);
        tracker.handle_update(agent_chunk("answer"), &meta(), &mut sb);
        let entry = sb.get(0).unwrap();
        assert!(!entry.is_running);
        assert_eq!(
            entry.display_mode,
            DisplayMode::Collapsed,
            "unpinned thinking still auto-collapses"
        );
    }
    #[test]
    fn pinned_execute_keeps_user_mode_across_block_upgrades() {
        use crate::scrollback::types::DisplayMode;
        let mut sb = scrollback_with_respect_manual_folds();
        let mut tracker = StreamUpdateTracker::new();
        let tc_id = "call_pinned_exec";
        tracker.handle_update(
            tool_call(tc_id, event_model::ToolKind::Execute, "Execute `sleep 5`"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(
            tool_update_in_progress(tc_id, b"tick 1\n"),
            &meta(),
            &mut sb,
        );
        sb.prepare_layout(80, 40);
        sb.set_selected(Some(0));
        sb.expand_selected();
        let entry = sb.get(0).unwrap();
        assert!(
            entry.display_mode_pinned,
            "expand after the first output tick (which makes Execute foldable) pins the entry"
        );
        assert_eq!(entry.display_mode, DisplayMode::Expanded);
        tracker.handle_update(
            tool_update_in_progress(tc_id, b"tick 1\ntick 2\n"),
            &meta(),
            &mut sb,
        );
        let entry = sb.get(0).unwrap();
        assert_eq!(
            entry.display_mode,
            DisplayMode::Expanded,
            "InProgress block upgrade must not reset a pinned entry (agent Execute default is Collapsed)"
        );
        assert!(entry.display_mode_pinned, "pin survives the block swap");
        tracker.handle_update(tool_update_completed(tc_id), &meta(), &mut sb);
        let entry = sb.get(0).unwrap();
        assert!(!entry.is_running);
        assert_eq!(
            entry.display_mode,
            DisplayMode::Expanded,
            "Completed upgrade + finish must not reset a pinned entry"
        );
    }
    #[test]
    fn respect_manual_folds_off_bypasses_finish_pin_guard() {
        // Preserve the non-activity fallback contract when grouping is disabled.
        crate::appearance::cache::set_group_tool_verbs(false);
        use crate::appearance::AppearanceConfig;
        use crate::scrollback::types::DisplayMode;
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = scrollback_with_respect_manual_folds();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("deep thought"), &meta(), &mut sb);
        sb.prepare_layout(80, 40);
        sb.set_selected(Some(0));
        sb.expand_selected();
        sb.collapse_selected();
        let entry = sb.get(0).unwrap();
        assert!(entry.display_mode_pinned);
        assert_eq!(entry.display_mode, DisplayMode::Truncated);
        let mut appearance = AppearanceConfig::default();
        appearance.scrollback.scroll.respect_manual_folds = false;
        sb.set_appearance(appearance);
        tracker.handle_update(agent_chunk("answer"), &meta(), &mut sb);
        assert_eq!(
            sb.get(0).unwrap().display_mode,
            DisplayMode::Collapsed,
            "flag off: finish applies the sticky mode to a pinned non-Expanded entry"
        );
    }
    /// Helper: build a NotificationMeta with a specific stream_start_ms.
    fn meta_stream(stream_start: i64) -> NotificationMeta {
        NotificationMeta {
            stream_start_ms: Some(stream_start),
            agent_timestamp_ms: Some(stream_start + 100),
            ..Default::default()
        }
    }
    /// Regression test: agent message (stream A) → thinking (stream B) → agent message (stream B).
    ///
    /// Without stream_start_ms boundary detection, stream B's agent message
    /// chunks were appended to stream A's entry because handle_thought_chunk
    /// never resets current_agent_msg.
    #[test]
    fn stream_start_breaks_agent_msg_across_streams() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let stream_a = meta_stream(1000);
        let stream_b = meta_stream(2000);
        tracker.handle_update(thought_chunk("thinking A"), &stream_a, &mut sb);
        tracker.handle_update(agent_chunk("answer A"), &stream_a, &mut sb);
        assert_eq!(sb.len(), 2);
        tracker.handle_update(thought_chunk("thinking B"), &stream_b, &mut sb);
        tracker.handle_update(agent_chunk("answer B"), &stream_b, &mut sb);
        assert_eq!(sb.len(), 4, "Each stream should produce separate entries");
        let agent_indices: Vec<usize> = (0..sb.len())
            .filter(|&i| matches!(sb.get(i).unwrap().block, RenderBlock::AgentMessage(_)))
            .collect();
        assert_eq!(
            agent_indices.len(),
            2,
            "Should have 2 separate agent message entries"
        );
        assert_ne!(
            sb.get(agent_indices[0]).unwrap().id,
            sb.get(agent_indices[1]).unwrap().id,
        );
    }
    /// Same stream_start_ms should NOT break messages — chunks append normally.
    #[test]
    fn same_stream_start_appends_normally() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let stream = meta_stream(1000);
        tracker.handle_update(agent_chunk("Hello "), &stream, &mut sb);
        tracker.handle_update(agent_chunk("world!"), &stream, &mut sb);
        assert_eq!(sb.len(), 1, "Same stream should append to one entry");
    }
    /// stream_start_ms change breaks thinking entries too.
    #[test]
    fn stream_start_breaks_thinking_across_streams() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let stream_a = meta_stream(1000);
        let stream_b = meta_stream(2000);
        tracker.handle_update(thought_chunk("thinking A"), &stream_a, &mut sb);
        assert!(tracker.current_thinking.is_some());
        tracker.handle_update(thought_chunk("thinking B"), &stream_b, &mut sb);
        assert_eq!(sb.len(), 2, "Each stream should get its own thinking entry");
        assert!(
            !sb.get(0).unwrap().is_running,
            "stream A thinking should be finished"
        );
    }
    /// Agent message in stream A, then agent message in stream B (no thinking between).
    #[test]
    fn stream_start_breaks_agent_msg_to_agent_msg() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let stream_a = meta_stream(1000);
        let stream_b = meta_stream(2000);
        tracker.handle_update(agent_chunk("message A"), &stream_a, &mut sb);
        tracker.handle_update(agent_chunk("message B"), &stream_b, &mut sb);
        assert_eq!(
            sb.len(),
            2,
            "Different streams should create separate agent messages"
        );
        assert!(
            !sb.get(0).unwrap().is_running,
            "stream A message should be finished"
        );
    }
    /// No stream_start_ms (old shell) should not break anything.
    #[test]
    fn no_stream_start_ms_preserves_existing_behavior() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(agent_chunk("Hello "), &meta(), &mut sb);
        tracker.handle_update(agent_chunk("world!"), &meta(), &mut sb);
        assert_eq!(
            sb.len(),
            1,
            "Without stream_start_ms, chunks should append normally"
        );
    }
    /// finish_turn resets last_stream_start_ms so the next turn starts fresh.
    #[test]
    fn finish_turn_resets_stream_start() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let stream = meta_stream(1000);
        tracker.handle_update(agent_chunk("turn 1"), &stream, &mut sb);
        assert_eq!(tracker.last_stream_start_ms, Some(1000));
        tracker.finish_turn(&mut sb);
        assert_eq!(
            tracker.last_stream_start_ms, None,
            "finish_turn should reset last_stream_start_ms"
        );
        tracker.handle_update(agent_chunk("turn 2"), &stream, &mut sb);
        assert_eq!(sb.len(), 2);
    }
    #[test]
    fn activity_none_by_default() {
        let tracker = StreamUpdateTracker::new();
        assert_eq!(tracker.activity(), None);
    }
    #[test]
    fn activity_thinking_when_thought_chunks_arrive() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("hmm..."), &meta(), &mut sb);
        assert_eq!(tracker.activity(), Some(TurnActivity::Thinking));
    }
    #[test]
    fn activity_responding_when_agent_chunks_arrive() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(agent_chunk("Here's my answer"), &meta(), &mut sb);
        assert_eq!(tracker.activity(), Some(TurnActivity::Responding));
    }
    #[test]
    fn activity_thinking_to_responding_transition() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("thinking..."), &meta(), &mut sb);
        assert_eq!(tracker.activity(), Some(TurnActivity::Thinking));
        tracker.handle_update(agent_chunk("answer"), &meta(), &mut sb);
        assert_eq!(tracker.activity(), Some(TurnActivity::Responding));
    }
    #[test]
    fn activity_tool_running_when_tool_pending() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "cargo test"),
            &meta(),
            &mut sb,
        );
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::ToolRunning {
                title: "cargo test".into(),
                description: None,
            })
        );
    }
    /// Foreground execute tools often carry a human `description` in raw_input
    /// (e.g. sleep with "Wait 5 seconds…"). Surface it for the spinner.
    #[test]
    fn activity_tool_running_prefers_description_from_raw_input() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            event_model::SessionUpdate::ToolCall(
                event_model::ToolCall::new(
                    event_model::ToolCallId::new(Arc::from("tc1")),
                    "run_terminal_command",
                )
                .kind(event_model::ToolKind::Execute)
                .status(event_model::ToolCallStatus::Pending)
                .content(vec![])
                .raw_input(Some(serde_json::json!({
                    "command": "sleep 5 && echo done",
                    "description": "Wait 5 seconds then print done",
                })))
                .locations(vec![]),
            ),
            &meta(),
            &mut sb,
        );
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::ToolRunning {
                title: "sleep 5 && echo done".into(),
                description: Some("Wait 5 seconds then print done".into()),
            })
        );
    }
    /// The initial ToolCall registers with kind=Other and title=tool_id
    /// (e.g. "Shell"). When raw_input carries a `command` field, activity()
    /// should show the command instead of the bare tool name.
    #[test]
    fn activity_extracts_command_from_raw_input_regardless_of_kind() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let tc = event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("tc1")), "Shell".to_string())
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Pending)
                .content(vec![])
                .raw_input(Some(
                    serde_json::json!({ "command": "gt stack submit --no-edit" }),
                ))
                .locations(vec![]),
        );
        tracker.handle_update(tc, &meta(), &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::ToolRunning {
                title: "gt stack submit --no-edit".into(),
                description: None
            }),
        );
    }
    #[test]
    fn activity_strips_redundant_session_cd_prefix() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let cwd = std::path::PathBuf::from("/proj");
        tracker.set_session_cwd(cwd.clone());
        let command = format!("cd {} && echo hi", cwd.display());
        let tc = event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(
                event_model::ToolCallId::new(Arc::from("tc-cd")),
                "Shell".to_string(),
            )
            .kind(event_model::ToolKind::Execute)
            .status(event_model::ToolCallStatus::Pending)
            .content(vec![])
            .raw_input(Some(serde_json::json!({ "command": command })))
            .locations(vec![]),
        );
        tracker.handle_update(tc, &meta(), &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::ToolRunning {
                title: "echo hi".into(),
                description: None
            }),
        );
    }
    #[test]
    fn activity_strips_windows_shaped_session_cd_on_unix_host() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let cwd = std::path::PathBuf::from(r"C:\Users\a\proj");
        tracker.set_session_cwd(cwd.clone());
        let command = r"cd C:\Users\a\proj && cargo test";
        let tc = event_model::SessionUpdate::ToolCall(
            event_model::ToolCall::new(
                event_model::ToolCallId::new(Arc::from("tc-win")),
                "Shell".to_string(),
            )
            .kind(event_model::ToolKind::Execute)
            .status(event_model::ToolCallStatus::Pending)
            .content(vec![])
            .raw_input(Some(serde_json::json!({ "command": command })))
            .locations(vec![]),
        );
        tracker.handle_update(tc, &meta(), &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::ToolRunning {
                title: "cargo test".into(),
                description: None
            }),
        );
    }
    #[test]
    fn execute_block_keeps_full_command_sets_header_display_when_peeled() {
        let tc = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("tc-exec")), "Execute")
            .kind(event_model::ToolKind::Execute)
            .status(event_model::ToolCallStatus::Completed)
            .content(vec![])
            .raw_input(Some(
                serde_json::json!({ "command": "cd /proj && echo hi" }),
            ))
            .locations(vec![]);
        let block = tool_call_to_block(&tc, Some(Path::new("/proj")));
        match &block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(exec)) => {
                assert_eq!(exec.command, "cd /proj && echo hi");
                assert_eq!(exec.header_display.as_deref(), Some("echo hi"));
            }
            other => panic!("expected Execute block, got {other:?}"),
        }
        assert_eq!(block.copy_meta().as_deref(), Some("cd /proj && echo hi"));
        let searchable = block.searchable_text().expect("searchable");
        assert!(
            searchable.contains("cd /proj && echo hi"),
            "searchable_text must retain full command: {searchable}"
        );
    }
    #[test]
    fn activity_none_after_finish_turn() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(agent_chunk("text"), &meta(), &mut sb);
        assert_eq!(tracker.activity(), Some(TurnActivity::Responding));
        tracker.finish_turn(&mut sb);
        assert_eq!(tracker.activity(), None);
    }
    #[test]
    fn activity_compaction_overrides_other_state() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(agent_chunk("text"), &meta(), &mut sb);
        assert_eq!(tracker.activity(), Some(TurnActivity::Responding));
        tracker.set_compaction_activity(Some(TurnActivity::AutoCompacting));
        assert_eq!(tracker.activity(), Some(TurnActivity::AutoCompacting));
        tracker.finish_turn(&mut sb);
        assert_eq!(tracker.activity(), None);
    }
    /// The blocking bg-plumbing tools are kept out of scrollback but the turn
    /// IS blocked on them — `activity()` must name the wait instead of the old
    /// generic `None` (→ "Waiting…"). Terminal-output only advertises once
    /// raw_input proves it blocking (`timeout_ms > 0`); subagent wait always blocks.
    #[test]
    fn activity_waiting_for_blocking_bg_plumbing_tools() {
        let cases = [
            ("Await", WaitingReason::Sleep),
            ("Sleep 5s", WaitingReason::Sleep),
        ];
        for (title, expected) in cases {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            tracker.handle_update(
                tool_call("t1", event_model::ToolKind::Other, title),
                &meta(),
                &mut sb,
            );
            assert_eq!(
                tracker.activity(),
                Some(TurnActivity::Waiting(expected.clone())),
                "title {title:?} should produce {expected:?}"
            );
        }
        for title in ["get_command_output"] {
            let mut sb = ScrollbackState::new();
            let mut tracker = StreamUpdateTracker::new();
            tracker.handle_update(
                tool_call("t1", event_model::ToolKind::Other, title),
                &meta(),
                &mut sb,
            );
            assert_eq!(
                tracker.activity(),
                None,
                "{title:?}: unknown blocking-ness must not advertise a wait"
            );
            tracker.handle_update(timeout_update("t1", 30_000), &meta(), &mut sb);
            assert_eq!(
                tracker.activity(),
                Some(TurnActivity::Waiting(WaitingReason::task_output())),
                "{title:?}: known-blocking wait must be named"
            );
        }
        for title in [
            "get_task_output",
            "get_command_or_subagent_output",
            "list_subagent",
            "get_subagent_status",
        ] {
            let tc = initial_tool_call("old-or-nonwait", title);
            assert!(
                blocking_wait_reason(&tc).is_none(),
                "{title:?} must not be a wait"
            );
            assert!(!is_bg_plumbing_tool(&tc), "{title:?} must remain visible");
        }
    }

    #[test]
    fn conversation_observe_extracts_conversation_ids_and_respects_wait_flag() {
        let mut tc = initial_tool_call("obs-1", "conversation_observe");
        tc.raw_input = Some(serde_json::json!({
            "conversationIds": ["conv-1", "conv-2"],
            "wait": true
        }));
        assert!(is_conversation_observe_tool(&tc));
        assert!(matches!(
            blocking_wait_reason(&tc),
            Some(WaitingReason::ConversationObserve {
                conversation_ids,
                waits: true,
                ..
            }) if conversation_ids == vec!["conv-1", "conv-2"]
        ));

        let mut poll = initial_tool_call("obs-2", "conversation_observe");
        poll.raw_input = Some(serde_json::json!({
            "conversationIds": ["conv-3"],
            "wait": false
        }));
        assert!(matches!(
            blocking_wait_reason(&poll),
            Some(WaitingReason::ConversationObserve {
                conversation_ids,
                waits: false,
                ..
            }) if conversation_ids == vec!["conv-3"]
        ));

        // Legacy v2 subagent tools are no longer treated as blocking waits.
        let mut legacy_wait = initial_tool_call("legacy", "wait_subagent");
        legacy_wait.raw_input = Some(serde_json::json!({"subagent_ids": ["old"]}));
        assert!(!is_bg_plumbing_tool(&legacy_wait));
        assert!(blocking_wait_reason(&legacy_wait).is_none());
    }

    #[test]
    fn subagent_list_and_status_variants_are_not_suppressed_or_waiting() {
        for variant in ["SubagentList", "SubagentStatus"] {
            let mut tc = initial_tool_call("subagent-query", "ordinary title");
            tc.raw_input = Some(serde_json::json!({"variant": variant}));
            assert!(!is_bg_plumbing_tool(&tc));
            assert!(blocking_wait_reason(&tc).is_none());
        }
    }

    #[test]
    fn conversation_observe_late_wait_update_activates_wait_without_scrollback_row() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            event_model::SessionUpdate::ToolCall(initial_tool_call("obs-late", "conversation_observe")),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 0);
        assert_eq!(tracker.activity(), None);
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
                event_model::ToolCallId::new(Arc::from("obs-late")),
                event_model::ToolCallUpdateFields::new().raw_input(Some(serde_json::json!({
                    "conversationIds": ["conv-late"],
                    "wait": true
                }))),
            )),
            &meta(),
            &mut sb,
        );
        assert!(matches!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::ConversationObserve {
                conversation_ids,
                waits: true,
                ..
            })) if conversation_ids == vec!["conv-late"]
        ));
    }
    /// A known-blocking wait must beat an open (residual/pre-created) thought entry.
    #[test]
    fn activity_known_blocking_wait_outranks_thinking() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(thought_chunk("planning the wait…"), &meta(), &mut sb);
        assert_eq!(tracker.activity(), Some(TurnActivity::Thinking));
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &meta(),
            &mut sb,
        );
        tracker.pre_create_thinking(&mut sb);
        assert!(
            tracker.current_thinking.is_some(),
            "precondition: residual/pre-created thinking is live"
        );
        tracker.handle_update(timeout_update("t1", 60_000), &meta(), &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output())),
            "known-blocking wait must beat Thinking for the status spinner"
        );
    }
    /// Thought chunks on the same stream must not erase an in-flight wait.
    #[test]
    fn thought_chunk_does_not_clear_active_blocking_wait() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let m = meta_stream(42);
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &m,
            &mut sb,
        );
        tracker.handle_update(timeout_update("t1", 60_000), &m, &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output()))
        );
        tracker.handle_update(thought_chunk("still waiting…"), &m, &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output())),
            "active wait must survive same-stream thought chunks"
        );
    }
    /// stream_start rollover must not pre-create a thought block during a wait.
    #[test]
    fn stream_start_does_not_pre_create_thinking_during_blocking_wait() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let m1 = meta_stream(1_000);
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &m1,
            &mut sb,
        );
        tracker.handle_update(timeout_update("t1", 30_000), &m1, &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output()))
        );
        let m2 = meta_stream(9_999);
        tracker.handle_update(timeout_update("t1", 30_000), &m2, &mut sb);
        assert!(
            tracker.current_thinking.is_none(),
            "must not pre-create thinking while a known-blocking wait is live"
        );
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output()))
        );
    }
    /// Regression: a resumed thought with no `stream_start_ms` must clear a
    /// stale wait (show Thinking, not a stuck wait spinner).
    #[test]
    fn resumed_thought_without_stream_start_clears_stale_wait() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let m = meta_stream(100);
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &m,
            &mut sb,
        );
        tracker.handle_update(timeout_update("t1", 60_000), &m, &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output())),
            "precondition: parkable wait is live"
        );
        tracker.handle_update(
            thought_chunk("resuming, let me check the output…"),
            &meta(),
            &mut sb,
        );
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Thinking),
            "resumed-round thought (no stream_start) must clear the stale wait"
        );
    }
    /// ToolCallUpdate carrying a `timeout_ms` raw_input (the shape the shell
    /// sends on the first InProgress update).
    fn timeout_update(id: &str, timeout_ms: u64) -> event_model::SessionUpdate {
        event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(id)),
            event_model::ToolCallUpdateFields::new()
                .raw_input(Some(serde_json::json!({ "timeout_ms": timeout_ms }))),
        ))
    }
    /// A blocking-wait reason is dropped when the suppressed tool completes, so
    /// the spinner stops showing it.
    #[test]
    fn blocking_wait_cleared_on_tool_completion() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(timeout_update("t1", 30_000), &meta(), &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output()))
        );
        tracker.handle_update(tool_update_completed("t1"), &meta(), &mut sb);
        assert_eq!(tracker.activity(), None);
    }
    /// `finish_turn` clears any lingering blocking-wait state.
    #[test]
    fn blocking_wait_cleared_by_finish_turn() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(timeout_update("t1", 30_000), &meta(), &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output()))
        );
        tracker.finish_turn(&mut sb);
        assert_eq!(tracker.activity(), None);
    }
    /// `kill_*` is suppressed but doesn't block the turn — no waiting reason.
    #[test]
    fn kill_tool_is_not_a_blocking_wait() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "kill_command_or_subagent"),
            &meta(),
            &mut sb,
        );
        assert_eq!(tracker.activity(), None);
    }
    /// A response stream outranks a still-open blocking wait: show Responding.
    #[test]
    fn streaming_overrides_blocking_wait() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(timeout_update("t1", 30_000), &meta(), &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::task_output()))
        );
        tracker.handle_update(agent_chunk("partial"), &meta(), &mut sb);
        assert_eq!(tracker.activity(), Some(TurnActivity::Responding));
    }
    /// A same-stream (co-batched) thought must not clear an active wait.
    #[test]
    fn same_stream_thought_after_wait_tool_keeps_blocking_wait() {
        crate::appearance::cache::set_show_thinking_blocks(true);
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let m = meta_stream(100);
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &m,
            &mut sb,
        );
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
                event_model::ToolCallId::new(Arc::from("t1")),
                event_model::ToolCallUpdateFields::new().raw_input(Some(serde_json::json!({
                    "task_ids": ["bg-1"],
                    "timeout_ms": 180_000,
                }))),
            )),
            &m,
            &mut sb,
        );
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::TaskOutput {
                task_ids: vec!["bg-1".into()],
                subject: None,
                waits: true,
            }))
        );
        tracker.handle_update(thought_chunk("planning next…"), &m, &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::TaskOutput {
                task_ids: vec!["bg-1".into()],
                subject: None,
                waits: true,
            })),
            "same-stream thought must not clear an active task-output wait"
        );
    }
    /// raw_input with task_ids on the first update populates the wait reason so
    /// the view can resolve a display subject from live bg task state.
    #[test]
    fn task_output_wait_captures_task_ids_from_raw_input_update() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("t1", event_model::ToolKind::Other, "get_command_output"),
            &meta(),
            &mut sb,
        );
        assert_eq!(tracker.activity(), None);
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
                event_model::ToolCallId::new(Arc::from("t1")),
                event_model::ToolCallUpdateFields::new().raw_input(Some(serde_json::json!({
                    "task_ids": ["bg-123", "bg-456"],
                    "timeout_ms": 30_000,
                }))),
            )),
            &meta(),
            &mut sb,
        );
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::TaskOutput {
                task_ids: vec!["bg-123".into(), "bg-456".into()],
                subject: None,
                waits: true,
            }))
        );
    }
    /// `waits` derives from raw_input `timeout_ms`: 0/missing are instant
    /// polls (not interject-eligible); only >0 marks a blocking wait.
    #[test]
    fn task_output_waits_tracks_timeout_ms() {
        let tc = |raw: Option<serde_json::Value>| {
            event_model::ToolCall::new(
                event_model::ToolCallId::new(std::sync::Arc::from("w")),
                "get_command_output",
            )
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Pending)
            .content(vec![])
            .raw_input(raw)
            .locations(vec![])
        };
        let waits = |raw| match blocking_wait_reason(&tc(raw)) {
            Some(WaitingReason::TaskOutput { waits, .. }) => waits,
            other => panic!("expected TaskOutput, got {other:?}"),
        };
        assert!(!waits(None), "missing raw_input defaults to instant poll");
        assert!(!waits(Some(serde_json::json!({ "task_ids": ["a"] }))));
        assert!(!waits(Some(
            serde_json::json!({ "task_ids": ["a"], "timeout_ms": 0 })
        )));
        assert!(waits(Some(
            serde_json::json!({ "task_ids": ["a"], "timeout_ms": 1 })
        )));
    }
    #[test]
    fn waiting_reason_label_uses_subject_when_present() {
        assert_eq!(
            WaitingReason::TaskOutput {
                task_ids: vec!["t1".into()],
                subject: Some("compile release".into()),
                waits: false,
            }
            .label(),
            "compile release…"
        );
        assert_eq!(
            WaitingReason::task_output().label(),
            "Waiting on task output…"
        );
        assert_eq!(
            WaitingReason::TaskOutput {
                task_ids: vec![],
                subject: Some("\n  first line  \nsecond".into()),
                waits: false,
            }
            .label(),
            "first line…"
        );
        let long = "x".repeat(80);
        let label = WaitingReason::TaskOutput {
            task_ids: vec![],
            subject: Some(long),
            waits: false,
        }
        .label();
        assert!(label.ends_with('…'));
        let inner = label.strip_suffix('…').unwrap();
        assert_eq!(inner.chars().count(), MAX_ACTIVITY_SUBJECT_CHARS);
    }
    #[test]
    fn format_waiting_for_subject_matches_label_shape() {
        assert_eq!(format_waiting_for_subject("run tests"), "run tests…");
        assert_eq!(format_waiting_for_subject("   "), "Waiting on task output…");
    }
    /// Solaris `conversation_spawn` is always non-blocking and suppressed from
    /// scrollback (owned by Conversation lifecycle rows + Conversations pane).
    #[test]
    fn conversation_spawn_is_suppressed_and_non_blocking() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let spawn = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("sp-1")), "conversation_spawn")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Pending)
            .raw_input(Some(serde_json::json!({
                "profileId": "explore",
                "prompt": "Inspect auth middleware"
            })));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(spawn), &meta(), &mut sb);
        assert_eq!(sb.len(), 0);
        assert!(tracker.has_active_tool("sp-1"));
        assert_eq!(
            tracker.activity(),
            None,
            "conversation_spawn is non-blocking in Solaris and must not register a wait"
        );
        tracker.handle_update(tool_update_completed("sp-1"), &meta(), &mut sb);
        assert!(!tracker.has_active_tool("sp-1"));
        assert_eq!(sb.len(), 0);
    }

    /// Solaris `conversation_observe` is suppressed from scrollback; only
    /// `wait: true` surfaces `WaitingReason::ConversationObserve`, while
    /// `wait: false` / omitted stays non-blocking.
    #[test]
    fn conversation_observe_distinguishes_blocking_wait_from_instant_poll() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let poll = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("obs-poll")), "conversation_observe")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Pending)
            .raw_input(Some(serde_json::json!({
                "conversationIds": ["conv_1"],
                "wait": false
            })));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(poll), &meta(), &mut sb);
        assert_eq!(sb.len(), 0);
        assert!(tracker.has_active_tool("obs-poll"));
        assert_eq!(
            tracker.activity(),
            None,
            "non-blocking conversation_observe(wait=false) must not surface a blocking wait"
        );

        // Late raw_input revealing wait=true promotes to ConversationObserve wait.
        let promote = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from("obs-poll")),
            event_model::ToolCallUpdateFields::new().raw_input(Some(serde_json::json!({
                "conversationIds": ["conv_1", "conv_2"],
                "wait": true
            }))),
        ));
        tracker.handle_update(promote, &meta(), &mut sb);
        assert_eq!(
            tracker.activity(),
            Some(TurnActivity::Waiting(WaitingReason::ConversationObserve {
                conversation_ids: vec!["conv_1".into(), "conv_2".into()],
                subject: None,
                waits: true,
            }))
        );
        tracker.handle_update(tool_update_completed("obs-poll"), &meta(), &mut sb);
        assert_eq!(tracker.activity(), None);
        assert!(!tracker.has_active_tool("obs-poll"));
        assert_eq!(sb.len(), 0);
    }

    /// Solaris `task_board` is suppressed from scrollback (owned by TodoPane).
    #[test]
    fn task_board_is_suppressed_from_scrollback() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let tb = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("tb-1")), "task_board")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Pending)
            .raw_input(Some(serde_json::json!({
                "action": "update",
                "items": []
            })));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(tb), &meta(), &mut sb);
        assert_eq!(sb.len(), 0);
        assert!(tracker.has_active_tool("tb-1"));
        tracker.handle_update(tool_update_completed("tb-1"), &meta(), &mut sb);
        assert!(!tracker.has_active_tool("tb-1"));
        assert_eq!(sb.len(), 0);
    }

    /// Solaris SDK control actions render as visually distinct system actions
    /// (excluded from ordinary tool verb groups) with resolved target labels.
    #[test]
    fn solaris_system_control_tools_render_as_system_actions_outside_tool_groups() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();

        let mut ask_meta = event_model::Meta::new();
        ask_meta.insert(
            "grow/tool".into(),
            serde_json::json!({ "name": "conversation_ask", "targetLabel": "Explore · quota logs" }),
        );
        let ask = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("ask-1")), "conversation_ask")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .meta(Some(ask_meta))
            .raw_input(Some(serde_json::json!({
                "targetId": "conv_1",
                "question": "Which file parses quota?"
            })))
            .raw_output(Some(serde_json::json!({
                "targetId": "conv_1",
                "answer": "src/quota.rs:42"
            })));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(ask), &meta(), &mut sb);

        let mut send_meta = event_model::Meta::new();
        send_meta.insert(
            "grow/tool".into(),
            serde_json::json!({ "name": "conversation_send", "targetLabel": "Coder · fix parser" }),
        );
        let send = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("send-1")), "conversation_send")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .meta(Some(send_meta))
            .raw_input(Some(serde_json::json!({
                "targetId": "conv_2",
                "content": "Focus on macOS parser first",
                "autoWake": true
            })))
            .raw_output(Some(serde_json::json!({
                "targetId": "conv_2",
                "status": "queued",
                "woke": true
            })));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(send), &meta(), &mut sb);

        let mut wt_meta = event_model::Meta::new();
        wt_meta.insert(
            "grow/tool".into(),
            serde_json::json!({ "name": "worktree_land", "targetLabel": "Coder · fix parser" }),
        );
        let wt = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("wt-1")), "worktree_land")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .meta(Some(wt_meta))
            .raw_input(Some(serde_json::json!({
                "action": "diff",
                "conversation_id": "conv_2"
            })));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(wt), &meta(), &mut sb);

        let load_skill = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("sk-1")), "load_skill")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({ "id": "rust-audit" })));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(load_skill), &meta(), &mut sb);

        let entries: Vec<_> = sb.iter_entries().map(|(_, e)| &e.block).collect();
        assert_eq!(entries.len(), 4);

        match &entries[0] {
            RenderBlock::ToolCall(ToolCallBlock::Other(b)) => {
                assert!(b.is_system_action());
                assert_eq!(b.name, "Ask conversation → Explore · quota logs");
                assert_eq!(b.summary, "Answered");
                assert!(ToolCallBlock::Other(b.clone()).verb_group_kind().is_none());
            }
            other => panic!("expected system Other block for conversation_ask, got {other:?}"),
        }
        match &entries[1] {
            RenderBlock::ToolCall(ToolCallBlock::Other(b)) => {
                assert!(b.is_system_action());
                assert_eq!(b.name, "Send to conversation → Coder · fix parser");
                assert_eq!(b.summary, "Delivered");
                assert!(
                    b.output
                        .as_deref()
                        .is_some_and(|out| out.contains("Auto wake: true")),
                    "expected Auto wake: true in details, got {:?}",
                    b.output
                );
                assert!(ToolCallBlock::Other(b.clone()).verb_group_kind().is_none());
            }
            other => panic!("expected system Other block for conversation_send, got {other:?}"),
        }
        match &entries[2] {
            RenderBlock::ToolCall(ToolCallBlock::Other(b)) => {
                assert!(b.is_system_action());
                assert_eq!(b.name, "Worktree diff → Coder · fix parser");
                assert_eq!(b.summary, "Done");
                assert!(ToolCallBlock::Other(b.clone()).verb_group_kind().is_none());
            }
            other => panic!("expected system Other block for worktree_land, got {other:?}"),
        }
        assert!(
            matches!(&entries[3], RenderBlock::ToolCall(ToolCallBlock::Skill(b)) if b.name.contains("rust-audit")),
            "Solaris load_skill with raw_input.id must map to ToolCallBlock::Skill, got {:?}",
            entries[3]
        );
    }
    fn available_commands_update(names: &[&str]) -> event_model::SessionUpdate {
        event_model::SessionUpdate::AvailableCommandsUpdate(event_model::AvailableCommandsUpdate::new(
            names
                .iter()
                .map(|n| event_model::AvailableCommand::new(n.to_string(), format!("{n} command")))
                .collect(),
        ))
    }
    #[test]
    fn tracker_captures_available_commands_update() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        assert!(tracker.take_pending_host_commands().is_none());
        let changed = tracker.handle_update(
            available_commands_update(&["flush", "compact"]),
            &meta(),
            &mut sb,
        );
        assert!(changed, "AvailableCommandsUpdate should signal redraw");
        let cmds = tracker
            .take_pending_host_commands()
            .expect("should have pending");
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name, "flush");
        assert_eq!(cmds[1].name, "compact");
    }
    #[test]
    fn tracker_single_drain_clears_pending() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        tracker.handle_update(available_commands_update(&["flush"]), &meta(), &mut sb);
        assert!(tracker.take_pending_host_commands().is_some());
        assert!(tracker.take_pending_host_commands().is_none());
    }
    #[test]
    fn tracker_latest_update_replaces_pending() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        tracker.handle_update(available_commands_update(&["old"]), &meta(), &mut sb);
        tracker.handle_update(
            available_commands_update(&["new_a", "new_b"]),
            &meta(),
            &mut sb,
        );
        let cmds = tracker
            .take_pending_host_commands()
            .expect("should have pending");
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name, "new_a");
        assert_eq!(cmds[1].name, "new_b");
    }
    #[test]
    fn native_tool_search_distinguishes_matches_admissions_and_unavailable_results() {
        let call = event_model::ToolCall::new("search", "search_tools")
            .kind(event_model::ToolKind::Other)
            .raw_input(Some(
                serde_json::json!({"group":"mcp:docs", "query":"find", "limit":1}),
            ));
        let project = |tc: &event_model::ToolCall| {
            let RenderBlock::ToolCall(ToolCallBlock::IntegrationSearch(block)) =
                tool_call_to_block(tc, None)
            else {
                panic!("expected tool search");
            };
            block
        };
        assert_eq!(project(&call).summary(), "Searching");
        assert_eq!(
            system_tool_activity_description(&call).as_deref(),
            Some("Searching tools")
        );
        let selection = call.clone().raw_input(Some(serde_json::json!({
            "names": ["mcp__docs__open", "mcp__docs__save"]
        })));
        assert_eq!(
            system_tool_activity_description(&selection).as_deref(),
            Some("Activating tools")
        );
        assert_eq!(project(&selection).summary(), "Activating");
        let failed = project(
            &call
                .clone()
                .status(event_model::ToolCallStatus::Failed)
                .content(vec![event_model::ToolCallContent::from("Unknown tool")]),
        );
        assert_eq!(failed.summary(), "Failed");
        assert!(failed.copy_text().contains("Unknown tool"));
        let completed = call.status(event_model::ToolCallStatus::Completed);
        for raw in [
            None,
            Some(serde_json::json!({"results": []})),
            Some(serde_json::json!("broken")),
        ] {
            assert_eq!(
                project(&completed.clone().raw_output(raw)).summary(),
                "Results unavailable"
            );
        }
        let empty = project(&completed.clone().raw_output(Some(serde_json::json!({
            "tools": [], "admitted": []
        }))));
        assert_eq!(empty.summary(), "0 results");
        let page = project(&completed.raw_output(Some(serde_json::json!({
            "tools": [{"name":"mcp__docs__find_note", "group":"mcp:docs", "kind":"mcp",
                       "description":"Find a note"}],
            "admitted": [], "totalMatched": 12
        }))));
        assert_eq!(page.summary(), "1 of 12 results");
        assert_eq!(page.query, "mcp:docs · find");
        assert!(page.copy_text().contains("mcp__docs__find_note"));
        assert!(!page.copy_text().contains("activated"));
    }

    #[test]
    fn tracker_extracts_tools_meta_from_available_commands_update() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        let update = event_model::SessionUpdate::AvailableCommandsUpdate(
            event_model::AvailableCommandsUpdate::new(vec![event_model::AvailableCommand::new(
                "loop".to_string(),
                "loop".to_string(),
            )])
            .meta(
                serde_json::json!({"tools": ["scheduler_create", "read_file"]})
                    .as_object()
                    .cloned(),
            ),
        );
        tracker.handle_update(update, &meta(), &mut sb);
        let tools = tracker
            .take_pending_runtime_tools()
            .expect("tools list should be present");
        assert_eq!(tools, vec!["scheduler_create", "read_file"]);
        assert!(tracker.take_pending_runtime_tools().is_none());
    }
    #[test]
    fn tracker_retains_shell_behavior_availability_projection() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        let update = event_model::SessionUpdate::AvailableCommandsUpdate(
            event_model::AvailableCommandsUpdate::new(vec![]).meta(
                serde_json::json!({
                    "grow/behaviorAvailability": {
                        "current": "goal",
                        "choices": [{
                            "behavior": "normal",
                            "supported": true,
                            "disposition": "unavailable",
                            "reason": "Goal is exclusive"
                        }]
                    }
                })
                .as_object()
                .cloned(),
            ),
        );
        tracker.handle_update(update, &meta(), &mut sb);
        let availability = tracker
            .behavior_availability()
            .expect("valid Shell projection should be retained");
        assert_eq!(availability.current, tools::types::BehaviorId::Goal);
        let normal = availability
            .choice(tools::types::BehaviorId::Normal)
            .expect("normal choice");
        assert_eq!(
            normal.disposition,
            tools::types::BehaviorAvailabilityDisposition::Unavailable
        );
        assert_eq!(normal.reason.as_deref(), Some("Goal is exclusive"));
        tracker.handle_update(
            event_model::SessionUpdate::ToolCall(
                event_model::ToolCall::new("retained-tool", "read").kind(event_model::ToolKind::Read),
            ),
            &meta(),
            &mut sb,
        );
        assert!(!tracker.tool_entries.is_empty());
        let fresh = tracker.fresh_transcript();
        assert!(fresh.tool_entries.is_empty());
        assert!(fresh.pending_tools.is_empty());
        assert_eq!(
            fresh.behavior_availability().unwrap().current,
            tools::types::BehaviorId::Goal,
        );
    }
    #[test]
    fn tracker_tools_meta_absent_when_meta_missing() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        tracker.handle_update(available_commands_update(&["loop"]), &meta(), &mut sb);
        assert!(tracker.take_pending_runtime_tools().is_none());
        assert!(tracker.take_pending_host_commands().is_some());
    }
    #[test]
    fn parse_tools_meta_handles_shape_variants() {
        assert_eq!(
            parse_tools_meta(serde_json::json!({"tools": ["a", "b"]}).as_object()),
            Some(vec!["a".to_string(), "b".to_string()]),
        );
        assert_eq!(parse_tools_meta(None), None);
        assert_eq!(
            parse_tools_meta(serde_json::json!({"other": 1}).as_object()),
            None,
        );
        assert_eq!(
            parse_tools_meta(serde_json::json!({"tools": "nope"}).as_object()),
            None,
        );
        assert_eq!(
            parse_tools_meta(serde_json::json!({"tools": ["a", 1, true, "b"]}).as_object()),
            Some(vec!["a".to_string(), "b".to_string()]),
        );
    }
    #[test]
    fn update_summary_is_compact_for_huge_tool_output() {
        let big = serde_json::to_value(vec![0u8; 100_000]).unwrap();
        let update = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from("call-1")),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::InProgress))
                .raw_output(Some(big)),
        ));
        let summary = update_summary(&update);
        assert!(
            summary.len() < 200,
            "summary must not scale with payload: {} bytes",
            summary.len()
        );
        assert!(summary.contains("tool_call_update"), "{summary}");
        assert!(summary.contains("id=call-1"), "{summary}");
        assert!(summary.contains("arr(100000)"), "{summary}");
    }
    #[test]
    fn update_summary_reports_chunk_text_size() {
        let summary = update_summary(&agent_chunk(&"x".repeat(5000)));
        assert!(summary.contains("agent_message_chunk"), "{summary}");
        assert!(summary.contains("text=5000B"), "{summary}");
        assert!(summary.len() < 100, "{summary}");
    }
    #[test]
    fn json_size_hint_shapes() {
        assert_eq!(json_size_hint(&serde_json::json!(null)), "null");
        assert_eq!(json_size_hint(&serde_json::json!("abcd")), "str(4B)");
        assert_eq!(json_size_hint(&serde_json::json!([1, 2, 3])), "arr(3)");
        assert_eq!(
            json_size_hint(&serde_json::json!({"output": [1, 2], "cmd": "ls"})),
            "obj(2 keys, ~4B)"
        );
    }
    #[test]
    fn meta_summary_handles_missing_fields() {
        assert_eq!(
            meta_summary(&NotificationMeta::default()),
            "seq=- tokens=- prompt=- stream_start=-"
        );
        let m = NotificationMeta {
            event_seq: Some(42),
            context_used_tokens: Some(1234),
            ..Default::default()
        };
        assert_eq!(
            meta_summary(&m),
            "seq=42 tokens=1234 prompt=- stream_start=-"
        );
    }
    #[test]
    fn build_and_parse_tools_meta_round_trip() {
        let names = vec!["scheduler_create".to_string(), "web_fetch".to_string()];
        let wire = serde_json::json!({ "tools": names });
        assert_eq!(parse_tools_meta(wire.as_object()), Some(names));
    }
    #[test]
    fn tracker_finish_turn_does_not_clear_pending_acp_commands() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        tracker.handle_update(available_commands_update(&["persist"]), &meta(), &mut sb);
        tracker.finish_turn(&mut sb);
        assert!(tracker.take_pending_host_commands().is_some());
    }
    #[test]
    fn tracker_finish_turn_does_not_clear_pending_acp_tools() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        let update = event_model::SessionUpdate::AvailableCommandsUpdate(
            event_model::AvailableCommandsUpdate::new(vec![event_model::AvailableCommand::new(
                "loop".to_string(),
                "loop".to_string(),
            )])
            .meta(
                serde_json::json!({"tools": ["scheduler_create"]})
                    .as_object()
                    .cloned(),
            ),
        );
        tracker.handle_update(update, &meta(), &mut sb);
        tracker.finish_turn(&mut sb);
        let tools = tracker
            .take_pending_runtime_tools()
            .expect("pending_runtime_tools should survive finish_turn");
        assert_eq!(tools, vec!["scheduler_create"]);
    }
    #[test]
    fn tracker_meta_less_update_preserves_prior_pending_acp_tools() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        let with_tools = event_model::SessionUpdate::AvailableCommandsUpdate(
            event_model::AvailableCommandsUpdate::new(vec![]).meta(
                serde_json::json!({"tools": ["scheduler_create"]})
                    .as_object()
                    .cloned(),
            ),
        );
        tracker.handle_update(with_tools, &meta(), &mut sb);
        tracker.handle_update(available_commands_update(&["loop"]), &meta(), &mut sb);
        let tools = tracker
            .take_pending_runtime_tools()
            .expect("prior pending tools should be preserved");
        assert_eq!(tools, vec!["scheduler_create"]);
    }
    /// Build a `ToolCall` that mimics the initial ACP register-early payload
    /// emitted by `acp_session.rs`: title comes from the model's function
    /// name, raw_input is None.
    fn initial_tool_call(id: &str, function_name: &str) -> event_model::ToolCall {
        event_model::ToolCall::new(
            event_model::ToolCallId::new(Arc::from(id)),
            function_name.to_string(),
        )
        .kind(event_model::ToolKind::Other)
        .status(event_model::ToolCallStatus::Pending)
    }

    // ── Advisory suggestion card (Task A) ─────────────────────────────────
    fn advisory_question() -> tools::implementations::grow_build::ask_user_question::Question {
        use tools::implementations::grow_build::ask_user_question::{Question, QuestionOption};
        Question {
            question: "Which cache?".into(),
            options: vec![
                QuestionOption {
                    label: "Redis".into(),
                    description: "in-memory".into(),
                    preview: None,
                    id: None,
                },
                QuestionOption {
                    label: "Postgres".into(),
                    description: "relational".into(),
                    preview: None,
                    id: None,
                },
            ],
            multi_select: Some(false),
            recommended_option: Some("Redis".into()),
            id: None,
        }
    }

    /// Completed ask tool call in the ACTUAL producer shape: the structured
    /// advisory payload rides `raw_output` as the typed `ToolOutput`; the
    /// content blocks carry only the model-facing message text.
    fn advisory_completed_tool_call(id: &str) -> event_model::SessionUpdate {
        use tools::types::output::{AdvisoryQuestion, AskUserQuestionOutput, ToolOutput};
        let output = AskUserQuestionOutput {
            message: "Proceeding with the Redis recommendation.".into(),
            advisory: Some(AdvisoryQuestion {
                tool_call_id: id.into(),
                questions: vec![advisory_question()],
            }),
        };
        let mut tc =
            event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from(id)), "ask user".to_string())
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .content(vec![])
                .locations(vec![]);
        tc.raw_output = Some(serde_json::to_value(ToolOutput::AskUserQuestion(output)).unwrap());
        event_model::SessionUpdate::ToolCall(tc)
    }

    fn advisory_failed_tool_call(id: &str) -> event_model::SessionUpdate {
        let mut tc =
            event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from(id)), "ask user".to_string())
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Failed)
                .content(vec![])
                .locations(vec![]);
        tc.raw_output = Some(serde_json::json!({"error": "transport dropped"}));
        event_model::SessionUpdate::ToolCall(tc)
    }

    fn advisory_cards_in(
        sb: &ScrollbackState,
    ) -> Vec<crate::scrollback::blocks::tool::AdvisoryCard> {
        let mut cards = Vec::new();
        for idx in 0..sb.len() {
            let Some(entry) = sb.get(idx) else { continue };
            if let RenderBlock::ToolCall(crate::scrollback::ToolCallBlock::Other(other)) =
                &entry.block
                && let Some(card) = &other.advisory
            {
                cards.push(card.clone());
            }
        }
        cards
    }

    #[test]
    fn advisory_success_result_confirms_card_from_typed_raw_output() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.present_advisory_card("sess-1", "call-a", vec![advisory_question()], &mut sb);
        // The old parser read the display content text and never found the
        // structured advisory; the typed raw_output parse confirms the card.
        assert!(tracker.handle_update(advisory_completed_tool_call("call-a"), &meta(), &mut sb));
        let cards = advisory_cards_in(&sb);
        assert_eq!(cards.len(), 1, "one card row after the result");
        assert_eq!(
            cards[0].status,
            crate::scrollback::blocks::tool::AdvisoryCardStatus::Confirmed
        );
        assert_eq!(cards[0].tool_call_id, "call-a");
        assert_eq!(cards[0].questions.len(), 1);
        assert_eq!(
            cards[0].questions[0].recommended_option.as_deref(),
            Some("Redis")
        );
    }

    #[test]
    fn advisory_cold_result_restores_card_without_ext_presentation() {
        // Fresh tracker + scrollback (reconnect/replay): no ext request is
        // replayed, the successful result alone restores one Confirmed card
        // with a fresh (Unobserved) reply projection.
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        assert!(tracker.handle_update(advisory_completed_tool_call("call-cold"), &meta(), &mut sb));
        let cards = advisory_cards_in(&sb);
        assert_eq!(cards.len(), 1);
        assert_eq!(
            cards[0].status,
            crate::scrollback::blocks::tool::AdvisoryCardStatus::Confirmed
        );
        assert_eq!(
            cards[0].reply_status,
            crate::scrollback::blocks::tool::AdvisoryReplyStatus::Unobserved
        );
        assert_eq!(cards[0].reply_open_intent, false);
    }

    #[test]
    fn advisory_failure_marks_presented_card_failed() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.present_advisory_card("sess-1", "call-f", vec![advisory_question()], &mut sb);
        assert!(tracker.handle_update(advisory_failed_tool_call("call-f"), &meta(), &mut sb));
        let cards = advisory_cards_in(&sb);
        assert_eq!(cards.len(), 1);
        assert_eq!(
            cards[0].status,
            crate::scrollback::blocks::tool::AdvisoryCardStatus::Failed
        );
    }

    #[test]
    fn advisory_duplicate_ext_and_ext_before_tool_call_keep_single_row() {
        // Duplicate ext delivery merges into the same card…
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.present_advisory_card("sess-1", "call-x", vec![advisory_question()], &mut sb);
        tracker.present_advisory_card("sess-1", "call-x", vec![advisory_question()], &mut sb);
        assert_eq!(advisory_cards_in(&sb).len(), 1, "duplicate ext → one card");
        // …and the ToolCall event landing AFTER the ext presentation folds
        // into the registered row instead of pushing a second one.
        assert!(tracker.handle_update(
            tool_call("call-x", event_model::ToolKind::Other, "ask user"),
            &meta(),
            &mut sb
        ));
        assert_eq!(
            advisory_cards_in(&sb).len(),
            1,
            "ext before ToolCall → one row"
        );
        let rows = (0..sb.len())
            .filter(|idx| {
                sb.get(*idx).is_some_and(|entry| {
                    matches!(
                        &entry.block,
                        RenderBlock::ToolCall(crate::scrollback::ToolCallBlock::Other(other))
                            if other.advisory.is_some()
                    )
                })
            })
            .count();
        assert_eq!(rows, 1);
    }

    #[test]
    fn advisory_duplicate_success_preserves_reply_projection() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.present_advisory_card("sess-1", "call-p", vec![advisory_question()], &mut sb);
        // Mark the card answered (as the admission callback would).
        let entry_id = (0..sb.len())
            .find_map(|idx| sb.get(idx).map(|entry| entry.id))
            .expect("card row");
        if let Some(entry) = sb.get_by_id_mut(entry_id)
            && let RenderBlock::ToolCall(crate::scrollback::ToolCallBlock::Other(other)) =
                &mut entry.block
            && let Some(card) = other.advisory.as_mut()
        {
            card.reply_status = crate::scrollback::blocks::tool::AdvisoryReplyStatus::Accepted;
            entry.invalidate_cache();
        }
        // A late duplicate successful result must not reset the projection.
        assert!(tracker.handle_update(advisory_completed_tool_call("call-p"), &meta(), &mut sb));
        let cards = advisory_cards_in(&sb);
        assert_eq!(cards.len(), 1);
        assert_eq!(
            cards[0].reply_status,
            crate::scrollback::blocks::tool::AdvisoryReplyStatus::Accepted
        );
        assert_eq!(
            cards[0].status,
            crate::scrollback::blocks::tool::AdvisoryCardStatus::Confirmed
        );
    }
    #[test]
    fn is_conversation_spawn_tool_recognizes_solaris_spawn_and_rejects_ordinary_tools() {
        assert!(is_conversation_spawn_tool(&initial_tool_call(
            "tc1",
            "conversation_spawn"
        )));
        assert!(!is_conversation_spawn_tool(&initial_tool_call(
            "tc2",
            "read_file"
        )));
        assert!(!is_conversation_spawn_tool(&initial_tool_call(
            "tc3",
            "task_board"
        )));
        assert!(!is_conversation_spawn_tool(&initial_tool_call(
            "tc4",
            "conversation_observe"
        )));
    }
    #[test]
    fn is_bg_plumbing_tool_recognizes_canonical_names_and_ids() {
        assert!(is_bg_plumbing_tool(&initial_tool_call(
            "t1",
            "get_command_output"
        )));
        assert!(is_bg_plumbing_tool(&initial_tool_call(
            "t2",
            "kill_command_or_subagent"
        )));
        assert!(is_bg_plumbing_tool(&initial_tool_call("t4", "kill_task")));
        assert!(is_bg_plumbing_tool(&initial_tool_call("t5", "AwaitShell")));
        assert!(is_bg_plumbing_tool(&initial_tool_call("t6", "Await")));
        let mut with_variant = initial_tool_call("t7", "anything");
        with_variant.raw_input = Some(serde_json::json!({"variant": "TaskOutput"}));
        assert!(is_bg_plumbing_tool(&with_variant));
        assert!(!is_bg_plumbing_tool(&initial_tool_call("t8", "read_file")));
        assert!(!is_bg_plumbing_tool(&initial_tool_call(
            "t9",
            "conversation_spawn"
        )));
    }
    #[test]
    fn blocking_conversation_observe_surfaces_as_conversation_wait_not_run_tool() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let observe = event_model::ToolCall::new(
            event_model::ToolCallId::new(Arc::from("obs-1")),
            "conversation_observe",
        )
        .kind(event_model::ToolKind::Other)
        .status(event_model::ToolCallStatus::Pending)
        .raw_input(Some(serde_json::json!({
            "conversationIds": ["conv_a"],
            "wait": true
        })));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(observe), &meta(), &mut sb);
        assert_eq!(sb.len(), 0);
        let activity = tracker.activity();
        assert!(
            !matches!(activity, Some(TurnActivity::ToolRunning { .. })),
            "conversation_observe must never surface as generic ToolRunning"
        );
        assert_eq!(
            activity,
            Some(TurnActivity::Waiting(WaitingReason::ConversationObserve {
                conversation_ids: vec!["conv_a".into()],
                subject: None,
                waits: true,
            }))
        );
    }
    /// Helper: create an InProgress ToolCallUpdate with raw_input containing is_background.
    fn tool_update_in_progress_bg(id: &str, output_bytes: &[u8]) -> event_model::SessionUpdate {
        use tools::types::output::{BashOutput, ToolOutput};
        let bash = BashOutput {
            output: output_bytes.to_vec(),
            output_for_prompt: String::new(),
            exit_code: 0,
            command: String::new(),
            truncated: false,
            signal: None,
            timed_out: false,
            description: None,
            current_dir: String::new(),
            output_file: String::new(),
            total_bytes: output_bytes.len(),
            output_delta: None,
            was_bare_echo: false,
        };
        event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from(id)),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::InProgress))
                .raw_output(serde_json::to_value(ToolOutput::Bash(bash)).ok())
                .raw_input(Some(serde_json::json!({
                    "command": "sleep 9999",
                    "is_background": true,
                    "description": "long running task"
                }))),
        ))
    }
    /// Eager kind=Other title=`run_terminal_command` must not flash in the TUI.
    #[test]
    fn eager_execute_function_name_is_loading_placeholder_not_label() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Other, "run_terminal_command"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        match &sb.get(0).unwrap().block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(ex)) => {
                assert!(
                    ex.command.is_empty(),
                    "must not use function name as command: {:?}",
                    ex.command
                );
            }
            other => panic!("expected loading Execute, got {other:?}"),
        }
        let _ = tracker.handle_update(tool_update_in_progress_bg("tc1", b""), &meta(), &mut sb);
        assert_eq!(sb.len(), 1, "real command keeps entry for demotion");
        match &sb.get(0).unwrap().block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(ex)) => {
                assert_eq!(ex.command, "sleep 9999");
                assert_eq!(ex.description.as_deref(), Some("long running task"));
            }
            other => panic!("expected refined Execute, got {other:?}"),
        }
        assert!(tracker.bg_deferred_tools.contains_key("tc1"));
        assert!(tracker.pending_tools.contains_key("tc1"));
    }
    /// `raw_input.command: ""` must still map Other+function-name to loading Execute
    /// (not leave a bold `run_terminal_command` Other label).
    #[test]
    fn empty_command_key_still_maps_function_name_to_loading_execute() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Other, "run_terminal_command"),
            &meta(),
            &mut sb,
        );
        let update = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from("tc1")),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::InProgress))
                .raw_input(Some(serde_json::json!({
                    "command": "",
                    "description": "still loading"
                }))),
        ));
        tracker.handle_update(update, &meta(), &mut sb);
        assert_eq!(sb.len(), 1);
        match &sb.get(0).unwrap().block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(ex)) => {
                assert!(ex.command.is_empty(), "empty command stays placeholder");
                assert_eq!(ex.description.as_deref(), Some("still loading"));
            }
            other => panic!("expected loading Execute, got {other:?}"),
        }
    }
    /// Real backgrounded `bash` command must not be treated as a placeholder.
    #[test]
    fn real_bash_command_is_not_dropped_on_bg_deferral() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "bash"),
            &meta(),
            &mut sb,
        );
        let update = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new(Arc::from("tc1")),
            event_model::ToolCallUpdateFields::new()
                .status(Some(event_model::ToolCallStatus::InProgress))
                .kind(Some(event_model::ToolKind::Execute))
                .raw_input(Some(serde_json::json!({
                    "command": "bash",
                    "is_background": true,
                    "description": "start a shell"
                }))),
        ));
        tracker.handle_update(update, &meta(), &mut sb);
        assert_eq!(
            sb.len(),
            1,
            "real command=bash must be kept for demotion, not dropped as placeholder"
        );
        assert!(tracker.pending_tools.contains_key("tc1"));
        assert!(tracker.bg_deferred_tools.contains_key("tc1"));
    }
    /// A completed function-name `Other` tool call that still carries BashOutput
    /// must preserve the command output + exit-code error (mirror of the Execute
    /// arm), not drop it when the kind was never refined to Execute.
    #[test]
    fn completed_other_function_name_preserves_bash_output() {
        use tools::types::output::{BashOutput, ToolOutput};
        let bash = BashOutput {
            output: b"hello from bg\n".to_vec(),
            output_for_prompt: String::new(),
            exit_code: 3,
            command: "echo hi".to_string(),
            truncated: false,
            signal: None,
            timed_out: false,
            description: None,
            current_dir: "/tmp".to_string(),
            output_file: String::new(),
            total_bytes: 14,
            output_delta: None,
            was_bare_echo: false,
        };
        let tc = event_model::ToolCall::new(
            event_model::ToolCallId::new(Arc::from("tc1")),
            "run_terminal_command".to_string(),
        )
        .kind(event_model::ToolKind::Other)
        .status(event_model::ToolCallStatus::Completed)
        .content(vec![])
        .raw_input(Some(serde_json::json!({ "command": "echo hi" })))
        .raw_output(serde_json::to_value(ToolOutput::Bash(bash)).ok())
        .locations(vec![]);
        match tool_call_to_block(&tc, None) {
            RenderBlock::ToolCall(ToolCallBlock::Execute(ex)) => {
                assert_eq!(ex.command, "echo hi");
                assert_eq!(ex.output.as_deref(), Some("hello from bg\n"));
                assert_eq!(ex.error.as_deref(), Some("exit code 3"));
            }
            other => panic!("expected Execute with output, got {other:?}"),
        }
    }
    /// Regression: when raw_input with is_background=true arrives after the
    /// Execute block was already created (late detection), the tool must still
    /// be moved to bg_deferred_tools so the task_backgrounded handler can
    /// demote the existing entry.
    #[test]
    fn bg_tool_late_detection_defers_existing_entry() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `sleep 9999`"),
            &meta(),
            &mut sb,
        );
        assert_eq!(tracker.pending_tools.len(), 1);
        tracker.handle_update(
            tool_update_in_progress("tc1", b"early output"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1, "Execute block should be created");
        assert!(
            tracker.pending_tools.get("tc1").unwrap().entry_id.is_some(),
            "entry_id should be set"
        );
        let modified = tracker.handle_update(
            tool_update_in_progress_bg("tc1", b"more output"),
            &meta(),
            &mut sb,
        );
        assert!(!modified, "late bg detection should suppress the update");
        assert!(
            tracker.pending_tools.contains_key("tc1"),
            "tool must stay in pending_tools so demotion handler can find entry_id"
        );
        assert!(
            tracker.bg_deferred_tools.contains_key("tc1"),
            "tool should also be in bg_deferred_tools to suppress future updates"
        );
        assert_eq!(sb.len(), 1);
    }
    /// Non-background Execute tools are unaffected by the late-detection path.
    #[test]
    fn non_bg_execute_unaffected_by_late_detection() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `ls`"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(
            tool_update_in_progress("tc1", b"file1.rs"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        assert_eq!(tracker.pending_tools.len(), 1);
        assert!(tracker.bg_deferred_tools.is_empty());
        tracker.handle_update(
            tool_update_in_progress("tc1", b"file1.rs\nfile2.rs"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1, "still one entry");
        assert_eq!(tracker.pending_tools.len(), 1, "still pending");
        assert!(
            tracker.bg_deferred_tools.is_empty(),
            "should not defer non-bg tool"
        );
    }
    /// Regression: handle_user_message must finish_running on pending tool entries
    /// before clearing them, otherwise Execute blocks are orphaned as "running".
    #[test]
    fn handle_user_message_finishes_pending_tool_entries() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `sleep 999`"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(
            tool_update_in_progress("tc1", b"waiting..."),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        assert!(sb.get(0).unwrap().is_running, "tool should be running");
        assert_eq!(tracker.pending_tools.len(), 1);
        tracker.handle_update(user_message("cancel that"), &meta(), &mut sb);
        assert!(
            !sb.get(0).unwrap().is_running,
            "Execute block should be finished by handle_user_message",
        );
        assert!(
            tracker.pending_tools.is_empty(),
            "pending_tools should be drained",
        );
        assert!(
            !sb.needs_animation(),
            "no entries should be animating after user message",
        );
    }
    /// Regression: finish_turn must call finish_running even for tools that are
    /// in bg_deferred_tools. The turn is over — the original Execute block must
    /// not stay orphaned as "running".
    #[test]
    fn finish_turn_finishes_bg_deferred_tool_entries() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            tool_call("tc1", event_model::ToolKind::Execute, "Execute `long cmd`"),
            &meta(),
            &mut sb,
        );
        tracker.handle_update(
            tool_update_in_progress("tc1", b"early output"),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        assert!(sb.get(0).unwrap().is_running);
        tracker.handle_update(
            tool_update_in_progress_bg("tc1", b"more output"),
            &meta(),
            &mut sb,
        );
        assert!(
            tracker.bg_deferred_tools.contains_key("tc1"),
            "tool should be in bg_deferred_tools",
        );
        assert!(
            tracker.pending_tools.contains_key("tc1"),
            "tool should still be in pending_tools",
        );
        tracker.finish_turn(&mut sb);
        assert!(
            !sb.get(0).unwrap().is_running,
            "Execute block must be finished even when in bg_deferred_tools",
        );
        assert!(
            tracker.pending_tools.is_empty(),
            "pending_tools should be drained",
        );
        assert!(
            !sb.needs_animation(),
            "no entries should be animating after finish_turn",
        );
        assert!(
            tracker.bg_deferred_tools.contains_key("tc1"),
            "bg_deferred_tools must survive finish_turn",
        );
    }
    /// Helper: create a UserMessageChunk with displayText in content block meta.
    fn user_message_with_display_text(
        raw_text: &str,
        display_text: &str,
        display_as_skill: bool,
    ) -> event_model::SessionUpdate {
        let mut meta_map = serde_json::Map::new();
        meta_map.insert(
            "displayText".into(),
            serde_json::Value::String(display_text.into()),
        );
        if display_as_skill {
            meta_map.insert("displayAsSkill".into(), serde_json::Value::Bool(true));
        }
        event_model::SessionUpdate::UserMessageChunk(event_model::ContentChunk::new(event_model::ContentBlock::Text(
            event_model::TextContent::new(raw_text.to_string())
                .meta(serde_json::Value::Object(meta_map).as_object().cloned()),
        )))
    }
    /// Replay with displayText in content meta shows clean display text
    /// instead of raw skill instructions.
    #[test]
    fn replay_display_text_override() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let raw = "# /loop -- schedule a recurring prompt\n\nParse the input below...";
        tracker.handle_update(
            user_message_with_display_text(raw, "/loop 1m print current time", true),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::UserPrompt(block) => {
                assert_eq!(
                    block.skill_token_ranges,
                    vec![0..5],
                    "leading /loop token styled as skill"
                );
                assert_eq!(block.text, "/loop 1m print current time");
            }
            other => panic!("expected UserPrompt, got {:?}", other),
        }
    }
    /// displayText with displayAsSkill=false creates a regular prompt block.
    #[test]
    fn replay_display_text_non_skill() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let raw = "some raw wire content";
        tracker.handle_update(
            user_message_with_display_text(raw, "clean display text", false),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::UserPrompt(block) => {
                assert!(
                    block.skill_token_ranges.is_empty(),
                    "should NOT be styled as skill"
                );
                assert_eq!(block.text, "clean display text");
            }
            other => panic!("expected UserPrompt, got {:?}", other),
        }
    }
    /// Without explicit display metadata, content is rendered verbatim; the
    /// pager never infers protocol semantics from XML or slash-shaped text.
    #[test]
    fn replay_without_display_metadata_renders_verbatim() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let xml = "<command-name>commit</command-name>\n\
                    <command-message>/commit</command-message>\n\
                    <command-args>fix typo</command-args>";
        tracker.handle_update(user_message(xml), &meta(), &mut sb);
        assert_eq!(sb.len(), 1);
        let entry = sb.get(0).unwrap();
        match &entry.block {
            RenderBlock::UserPrompt(block) => {
                assert!(block.skill_token_ranges.is_empty());
                assert_eq!(block.text, xml);
            }
            other => panic!("expected UserPrompt, got {:?}", other),
        }
        let mut sb2 = ScrollbackState::new();
        let mut tracker2 = StreamUpdateTracker::new();
        tracker2.handle_update(user_message("/help"), &meta(), &mut sb2);
        let entry2 = sb2.get(0).unwrap();
        match &entry2.block {
            RenderBlock::UserPrompt(block) => {
                assert!(block.skill_token_ranges.is_empty());
                assert_eq!(block.text, "/help");
            }
            other => panic!("expected UserPrompt, got {:?}", other),
        }
    }
    fn user_message_with_chunk_meta(text: &str, chunk_meta: event_model::Meta) -> event_model::SessionUpdate {
        event_model::SessionUpdate::UserMessageChunk(
            event_model::ContentChunk::new(event_model::ContentBlock::Text(event_model::TextContent::new(
                text.to_string(),
            )))
            .meta(Some(chunk_meta)),
        )
    }
    /// Scrollback hiding is an explicit chunk property. Prompt-id spelling is
    /// identity only and never carries visibility semantics.
    #[test]
    fn replay_hides_user_echo_only_by_explicit_chunk_meta() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let monitor_xml = "\
<monitor-event task_id=\"019e0000-0000-7000-8000-000000000001\">\n\
[CI] IN_PROGRESS=5 SUCCESS=38\n\
</monitor-event>";
        let mut hide_meta = event_model::Meta::new();
        hide_meta.insert("hideFromScrollback".into(), serde_json::json!(true));
        assert!(
            !tracker.handle_update(
                user_message_with_chunk_meta(monitor_xml, hide_meta),
                &meta(),
                &mut sb,
            ),
            "hideFromScrollback meta must suppress regardless of text shape"
        );
        let mut identity_only = meta();
        identity_only.prompt_id = Some("task-completed-bg-1".into());
        assert!(tracker.handle_update(
            user_message("arbitrary visible body"),
            &identity_only,
            &mut sb,
        ));
        assert!(
            tracker.handle_update(user_message("please check the CI status"), &meta(), &mut sb),
            "real user text must still render"
        );
        assert_eq!(sb.len(), 2);
    }
    /// Helper: UserMessageChunk with `skillTokenRanges` in content-block meta.
    fn user_message_with_token_ranges(text: &str, ranges: serde_json::Value) -> event_model::SessionUpdate {
        let mut meta_map = event_model::Meta::new();
        meta_map.insert("skillTokenRanges".into(), ranges);
        event_model::SessionUpdate::UserMessageChunk(event_model::ContentChunk::new(event_model::ContentBlock::Text(
            event_model::TextContent::new(text.to_string()).meta(Some(meta_map)),
        )))
    }
    /// `skillTokenRanges` meta round-trips into a token-styled block: same
    /// text, same ranges.
    #[test]
    fn replay_skill_token_ranges_styles_block() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            user_message_with_token_ranges(
                "great /pr-workflow all good now",
                serde_json::json!([[6, 18]]),
            ),
            &meta(),
            &mut sb,
        );
        assert_eq!(sb.len(), 1);
        match &sb.get(0).unwrap().block {
            RenderBlock::UserPrompt(block) => {
                assert_eq!(block.text, "great /pr-workflow all good now");
                assert_eq!(block.skill_token_ranges, vec![6..18]);
            }
            other => panic!("expected UserPrompt, got {:?}", other),
        }
    }
    /// `skillTokenRanges` index the wire text, so a `displayText` override (a
    /// different coordinate space) IGNORES them — `displayAsSkill` keeps
    /// owning that branch. No first-party producer stamps both.
    #[test]
    fn replay_display_text_ignores_skill_token_ranges() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        let mut meta_map = serde_json::Map::new();
        meta_map.insert(
            "displayText".into(),
            serde_json::Value::String("/commit now".into()),
        );
        meta_map.insert("displayAsSkill".into(), serde_json::Value::Bool(true));
        meta_map.insert("skillTokenRanges".into(), serde_json::json!([[3, 10]]));
        tracker.handle_update(
            event_model::SessionUpdate::UserMessageChunk(event_model::ContentChunk::new(event_model::ContentBlock::Text(
                event_model::TextContent::new("raw wire text".to_string()).meta(Some(meta_map)),
            ))),
            &meta(),
            &mut sb,
        );
        match &sb.get(0).unwrap().block {
            RenderBlock::UserPrompt(block) => {
                assert_eq!(block.text, "/commit now", "displayText still applies");
                assert_eq!(
                    block.skill_token_ranges,
                    vec![0..7],
                    "displayAsSkill styling (leading token), not the wire-space ranges"
                );
            }
            other => panic!("expected UserPrompt, got {:?}", other),
        }
    }
    /// Malformed/out-of-bounds ranges never panic; the block degrades to a
    /// plain prompt.
    #[test]
    fn replay_malformed_skill_token_ranges_degrade_to_plain() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        tracker.handle_update(
            user_message_with_token_ranges(
                "short text",
                serde_json::json!([[100, 200], "bogus", [3]]),
            ),
            &meta(),
            &mut sb,
        );
        match &sb.get(0).unwrap().block {
            RenderBlock::UserPrompt(block) => {
                assert_eq!(block.text, "short text");
                assert!(
                    block.skill_token_ranges.is_empty(),
                    "invalid ranges dropped"
                );
            }
            other => panic!("expected UserPrompt, got {:?}", other),
        }
    }
    #[test]
    fn call_mcp_tool_coerced_to_use_tool_renders_block() {
        let tc = event_model::ToolCall::new(event_model::ToolCallId::new(Arc::from("mcp1")), "grafana__search")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .content(vec![])
            .raw_input(Some(serde_json::json!(
                { "variant" : "UseTool", "tool_name" : "grafana__search",
                "tool_input" : { "query" : "alerts" } }
            )))
            .locations(vec![]);
        let block = tool_call_to_block(&tc, None);
        let RenderBlock::ToolCall(ToolCallBlock::UseTool(ut)) = block else {
            panic!("expected UseTool block, got {block:?}");
        };
        assert_eq!(ut.tool_name, "grafana__search");
    }
    #[test]
    fn mcp_image_result_renders_redacted_use_tool_text() {
        use crate::scrollback::block::BlockContent;
        use crate::scrollback::types::{BlockContext, DisplayMode};
        use tools::types::output::{MCPOutput, ToolOutput};

        let image_bytes = "A".repeat(2048);
        let result = ToolOutput::MCP(
            MCPOutput::okay_output(
                "image".to_owned(),
                "server".to_owned(),
                "before [image content will be provided separately] after".to_owned(),
            )
            .with_extracted_images(vec![tools::util::base64_images::ExtractedImage {
                data: image_bytes.clone(),
                mime_type: "image/png".to_owned(),
            }]),
        );
        let raw = serde_json::to_value(result).unwrap();
        assert!(!raw.to_string().contains(&image_bytes));
        let tc = event_model::ToolCall::new(event_model::ToolCallId::new("mcp-image"), "use_tool")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .content(vec![])
            .raw_input(Some(serde_json::json!({
                "variant": "UseTool", "tool_name": "server__image", "tool_input": {}
            })))
            .raw_output(Some(raw));
        let RenderBlock::ToolCall(ToolCallBlock::UseTool(block)) = tool_call_to_block(&tc, None)
        else {
            panic!("MCP result must use the UseTool renderer");
        };
        let rendered = block.output(&BlockContext {
            width: 80,
            mode: DisplayMode::Expanded,
            is_running: false,
            raw: false,
            max_lines: None,
            appearance: Default::default(),
            is_selected: false,
            cwd: None,
        });
        let visible = rendered
            .lines
            .iter()
            .flat_map(|line| line.content.spans.iter())
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(visible.contains("image content will be provided separately"));
        assert!(!visible.contains(&image_bytes));
    }
    #[test]
    fn call_mcp_tool_no_raw_input_does_not_panic() {
        let tc = event_model::ToolCall::new(
            event_model::ToolCallId::new(Arc::from("mcp2")),
            "linear__save_issue",
        )
        .kind(event_model::ToolKind::Other)
        .status(event_model::ToolCallStatus::Pending)
        .content(vec![])
        .locations(vec![]);
        let _block = tool_call_to_block(&tc, None);
    }
    #[test]
    fn generic_tool_content_has_one_role_for_success_or_failure() {
        let text_content = || {
            vec![event_model::ToolCallContent::from(event_model::ContentBlock::Text(
                event_model::TextContent::new("diagnostic"),
            ))]
        };
        let failed = event_model::ToolCall::new(event_model::ToolCallId::new("failed"), "unknown_tool")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Failed)
            .content(text_content());
        let completed = event_model::ToolCall::new(event_model::ToolCallId::new("completed"), "known_tool")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .content(text_content());

        let RenderBlock::ToolCall(ToolCallBlock::Other(failed)) = tool_call_to_block(&failed, None)
        else {
            panic!("expected generic failed tool block");
        };
        assert_eq!(failed.error.as_deref(), Some("diagnostic"));
        assert!(
            failed.output.is_none(),
            "failure text must not render twice"
        );

        let RenderBlock::ToolCall(ToolCallBlock::Other(completed)) =
            tool_call_to_block(&completed, None)
        else {
            panic!("expected generic completed tool block");
        };
        assert!(completed.error.is_none());
        assert_eq!(completed.output.as_deref(), Some("diagnostic"));
    }
    #[test]
    fn cursor_todo_write_suppressed_by_title() {
        assert!(is_todo_tool(&initial_tool_call("tc1", "TodoWrite")));
        assert!(is_todo_tool(&initial_tool_call("tc2", "Updating plan")));
        assert!(is_todo_tool(&initial_tool_call("tc3", "todo_write")));
    }
    #[test]
    fn todo_write_suppressed_by_variant() {
        let mut tc = initial_tool_call("tc1", "anything");
        tc.raw_input = Some(serde_json::json!({ "variant" : "TodoWrite" }));
        assert!(is_todo_tool(&tc));
    }
    #[test]
    fn pascal_case_todo_write_suppressed_from_scrollback() {
        let mut sb = ScrollbackState::new();
        let mut tracker = StreamUpdateTracker::new();
        for (i, title) in ["TodoWrite", "Updating plan"].iter().enumerate() {
            let id = format!("tc-todo-{i}");
            tracker.handle_update(
                tool_call(&id, event_model::ToolKind::Think, title),
                &meta(),
                &mut sb,
            );
            assert_eq!(
                sb.len(),
                0,
                "todo tool with title={title:?} must be suppressed"
            );
        }
    }

    #[test]
    fn solaris_conversation_ask_and_consulted_project_structured_qa_as_system_actions() {
        let mut ask_meta = event_model::Meta::new();
        ask_meta.insert(
            "grow/tool".into(),
            serde_json::json!({ "name": "conversation_ask", "targetLabel": "Explore · receipt audit" }),
        );
        let call = event_model::ToolCall::new(event_model::ToolCallId::new("ask-conv"), "conversation_ask")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .meta(Some(ask_meta))
            .raw_input(Some(serde_json::json!({
                "targetId": "conv_123456789",
                "question": "Which stage owns the receipt?"
            })))
            .raw_output(Some(serde_json::json!({
                "targetId": "conv_123456789",
                "answer": "The child inbox owns it."
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(block)) = tool_call_to_block(&call, None)
        else {
            panic!("expected communication row");
        };
        assert!(block.is_system_action());
        assert_eq!(block.name, "Ask conversation → Explore · receipt audit");
        assert_eq!(block.summary, "Answered");
        let details = block.output.as_deref().expect("full details");
        for expected in [
            "Target ID: conv_123456789",
            "Question: Which stage owns the receipt?",
            "Answer: The child inbox owns it.",
        ] {
            assert!(details.contains(expected), "missing {expected}: {details}");
        }

        let consulted = event_model::ToolCall::new(
            event_model::ToolCallId::new("consulted-1"),
            "conversation_consulted",
        )
        .kind(event_model::ToolKind::Other)
        .status(event_model::ToolCallStatus::Completed)
        .raw_input(Some(serde_json::json!({
            "fromConversationId": "main",
            "question": "What failed in CI?"
        })))
        .raw_output(Some(serde_json::json!({
            "answer": "Lint timed out.",
            "answeredBy": "conv_123456789"
        })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(cblock)) =
            tool_call_to_block(&consulted, None)
        else {
            panic!("expected consulted row");
        };
        assert!(cblock.is_system_action());
        assert_eq!(cblock.name, "Consulted by main");
        assert_eq!(cblock.summary, "Answered");
        let cdetails = cblock.output.as_deref().expect("consulted details");
        assert!(cdetails.contains("Question: What failed in CI?"));
        assert!(cdetails.contains("Answer: Lint timed out."));
    }

    #[test]
    fn get_inquiry_keeps_lookup_success_separate_from_failed_business_result() {
        let call = event_model::ToolCall::new(event_model::ToolCallId::new("lookup"), "get_inquiry")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "variant": "GetInquiry",
                "inquiry_id": "inquiry-9"
            })))
            .raw_output(Some(serde_json::json!({
                "type": "CoordinationInquiryState",
                "inquiryId": "inquiry-9",
                "phase": "finished",
                "outcome": {
                    "inquiryId": "inquiry-9",
                    "status": "failed",
                    "error": {"code": "peer_unavailable", "message": "peer closed"}
                }
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(block)) = tool_call_to_block(&call, None)
        else {
            panic!("expected communication row");
        };
        assert_eq!(block.summary, "Lookup complete · inquiry Failed");
        assert!(block.error.is_none(), "lookup itself completed");
        assert!(block.output.as_deref().is_some_and(|details| {
            details.contains("Error: peer closed") && details.contains("inquiry-9")
        }));
    }

    #[test]
    fn solaris_conversation_send_projects_delivery_and_steer_status() {
        let mut send_meta = event_model::Meta::new();
        send_meta.insert(
            "grow/tool".into(),
            serde_json::json!({ "name": "conversation_send", "targetLabel": "Coder · parser" }),
        );
        let delivered = event_model::ToolCall::new(event_model::ToolCallId::new("send-1"), "conversation_send")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .meta(Some(send_meta.clone()))
            .raw_input(Some(serde_json::json!({
                "targetId": "conv_coder",
                "content": "Run cargo test after editing.",
                "autoWake": true
            })))
            .raw_output(Some(serde_json::json!({
                "targetId": "conv_coder",
                "messageId": "msg-42",
                "status": "queued",
                "woke": true
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(block)) =
            tool_call_to_block(&delivered, None)
        else {
            panic!("expected send row");
        };
        assert!(block.is_system_action());
        assert_eq!(block.name, "Send to conversation → Coder · parser");
        assert_eq!(block.summary, "Delivered");
        assert!(
            block
                .communication_data()
                .is_some_and(|d| d.contains("msg-42"))
        );

        let failed = event_model::ToolCall::new(event_model::ToolCallId::new("send-2"), "conversation_send")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Failed)
            .meta(Some(send_meta))
            .raw_input(Some(serde_json::json!({
                "targetId": "conv_coder",
                "content": "Stop"
            })))
            .raw_output(Some(serde_json::json!({
                "error": "conversation-closed",
                "message": "target conversation is closed"
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(fblock)) = tool_call_to_block(&failed, None)
        else {
            panic!("expected failed send row");
        };
        assert_eq!(fblock.summary, "Failed");
        assert_eq!(fblock.error.as_deref(), Some("target conversation is closed"));
    }

    #[test]
    fn null_optional_result_fields_do_not_become_visible_answers() {
        let call = event_model::ToolCall::new(event_model::ToolCallId::new("ask-null"), "conversation_ask")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "targetId": "main",
                "question": "Is the receipt durable?"
            })))
            .raw_output(Some(serde_json::json!({
                "targetId": "main",
                "answer": null,
                "error": null
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(block)) = tool_call_to_block(&call, None)
        else {
            panic!("expected communication row");
        };
        let details = block.output.as_deref().expect("communication details");
        assert!(!details.contains("Answer: null"), "{details}");
        assert!(!details.contains("Error: null"), "{details}");
        assert!(
            details.contains("\"answer\": null"),
            "raw result is preserved: {details}"
        );
        assert!(
            details.contains("\"error\": null"),
            "raw result is preserved: {details}"
        );
    }

    #[test]
    fn get_inquiry_phase_is_visible_when_no_terminal_outcome_exists() {
        for phase in ["queued", "running"] {
            let call = event_model::ToolCall::new(event_model::ToolCallId::new("lookup-phase"), "get_inquiry")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({
                    "variant": "GetInquiry",
                    "inquiry_id": "inquiry-phase"
                })))
                .raw_output(Some(serde_json::json!({
                    "type": "CoordinationInquiryState",
                    "inquiryId": "inquiry-phase",
                    "phase": phase
                })));
            let RenderBlock::ToolCall(ToolCallBlock::Other(block)) =
                tool_call_to_block(&call, None)
            else {
                panic!("expected communication row");
            };
            assert!(
                block.summary.to_ascii_lowercase().contains(phase),
                "phase={phase}, summary={}",
                block.summary
            );
            assert!(
                block
                    .output
                    .as_deref()
                    .is_some_and(|details| details.contains(&format!("Phase: {phase}")))
            );
        }
    }

    #[test]
    fn solaris_system_tools_and_canonical_mcp_tools_classify_without_v2_variants() {
        let cancel = event_model::ToolCall::new(event_model::ToolCallId::new("c1"), "conversation_cancel")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({"targetId": "conv_9"})));
        let RenderBlock::ToolCall(ToolCallBlock::Other(cblock)) = tool_call_to_block(&cancel, None)
        else {
            panic!("expected system cancel row");
        };
        assert!(cblock.is_system_action());
        assert_eq!(cblock.name, "Cancel conversation → conv_9");
        assert_eq!(cblock.summary, "Cancelled");

        // conversation_terminate: system action, live title refresh, activity label, and replay JSON error extraction.
        let terminate_pending = event_model::ToolCall::new(event_model::ToolCallId::new("cl0"), "conversation_terminate")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::InProgress)
            .raw_input(Some(serde_json::json!({"targetId": "conv_9"})));
        assert_eq!(
            system_tool_activity_description(&terminate_pending).as_deref(),
            Some("Terminating conv_9")
        );
        let RenderBlock::ToolCall(ToolCallBlock::Other(mut term_ok)) = tool_call_to_block(
            &event_model::ToolCall::new(event_model::ToolCallId::new("cl1"), "conversation_terminate")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({"targetId": "conv_9"}))),
            None,
        ) else {
            panic!("expected system terminate row");
        };
        assert!(term_ok.is_system_action());
        assert_eq!(term_ok.name, "Terminate conversation → conv_9");
        assert_eq!(term_ok.summary, "Terminated");
        assert_eq!(term_ok.target_conversation_id.as_deref(), Some("conv_9"));
        assert!(term_ok.retarget_conversation_label("Audit parser"));
        assert_eq!(term_ok.name, "Terminate conversation → Audit parser");

        let term_replay_err = event_model::ToolCall::new(event_model::ToolCallId::new("cl2"), "conversation_terminate")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Failed)
            .raw_input(Some(serde_json::json!({"targetId": "main"})))
            .raw_output(Some(serde_json::json!({
                "error": {
                    "code": "not-descendant",
                    "message": "Target is not a strict descendant."
                }
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(term_err_block)) =
            tool_call_to_block(&term_replay_err, None)
        else {
            panic!("expected failed terminate row");
        };
        assert_eq!(term_err_block.summary, "Failed");
        assert_eq!(
            term_err_block.error.as_deref(),
            Some("Target is not a strict descendant.")
        );

        // conversation_configure: immediate vs queued, explicit effort: null -> effort: off, live retargeting.
        let cfg_pending = event_model::ToolCall::new(event_model::ToolCallId::new("cfg0"), "conversation_configure")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::InProgress)
            .raw_input(Some(serde_json::json!({"targetId": "conv_9", "model": "openai/gpt-5"})));
        assert_eq!(
            system_tool_activity_description(&cfg_pending).as_deref(),
            Some("Configuring conv_9")
        );
        let RenderBlock::ToolCall(ToolCallBlock::Other(mut cfg_queued)) = tool_call_to_block(
            &event_model::ToolCall::new(event_model::ToolCallId::new("cfg1"), "conversation_configure")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({
                    "targetId": "conv_9",
                    "model": "openai/gpt-5",
                    "effort": "high"
                })))
                .raw_output(Some(serde_json::json!({
                    "conversationId": "conv_9",
                    "applied": "queued",
                    "model": "openai/gpt-5",
                    "effort": "high"
                }))),
            None,
        ) else {
            panic!("expected configure row");
        };
        assert!(cfg_queued.is_system_action());
        assert_eq!(cfg_queued.name, "Configure conversation → conv_9");
        assert_eq!(
            cfg_queued.summary,
            "Queued (next boundary) · openai/gpt-5 · effort: high"
        );
        assert!(cfg_queued.retarget_conversation_label("Audit parser"));
        assert_eq!(cfg_queued.name, "Configure conversation → Audit parser");

        let RenderBlock::ToolCall(ToolCallBlock::Other(cfg_off)) = tool_call_to_block(
            &event_model::ToolCall::new(event_model::ToolCallId::new("cfg2"), "conversation_configure")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({
                    "targetId": "conv_9",
                    "effort": null
                })))
                .raw_output(Some(serde_json::json!({
                    "conversationId": "conv_9",
                    "applied": "immediate",
                    "model": "openai/gpt-5"
                }))),
            None,
        ) else {
            panic!("expected configure clear-effort row");
        };
        assert_eq!(cfg_off.summary, "Applied · effort: off");

        // conversation_delegate: system action, activity label, running vs queued status.
        let del_pending = event_model::ToolCall::new(event_model::ToolCallId::new("del0"), "conversation_delegate")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::InProgress)
            .raw_input(Some(serde_json::json!({"targetId": "conv_9", "prompt": "Check logs"})));
        assert_eq!(
            system_tool_activity_description(&del_pending).as_deref(),
            Some("Delegating to conv_9")
        );
        let RenderBlock::ToolCall(ToolCallBlock::Other(del_queued)) = tool_call_to_block(
            &event_model::ToolCall::new(event_model::ToolCallId::new("del1"), "conversation_delegate")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({"targetId": "conv_9", "prompt": "Check logs"})))
                .raw_output(Some(serde_json::json!({
                    "delegationRef": "del_1",
                    "targetConversationId": "conv_9",
                    "status": "queued"
                }))),
            None,
        ) else {
            panic!("expected delegate row");
        };
        assert!(del_queued.is_system_action());
        assert_eq!(del_queued.name, "Delegate to conversation → conv_9");
        assert_eq!(del_queued.summary, "Queued");

        // Failed conversation_send must render solely under Error (never duplicated as Answer).
        let live_failed = event_model::ToolCall::new(event_model::ToolCallId::new("s-live"), "conversation_send")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Failed)
            .raw_input(Some(serde_json::json!({
                "targetId": "conv_ephem",
                "content": "Apply patch"
            })))
            .raw_output(Some(serde_json::Value::String("target-closed".to_owned())));
        let RenderBlock::ToolCall(ToolCallBlock::Other(live_block)) =
            tool_call_to_block(&live_failed, None)
        else {
            panic!("expected communication row");
        };
        assert_eq!(live_block.summary, "Failed");
        assert_eq!(live_block.error.as_deref(), Some("target-closed"));
        let live_details = live_block.output.as_deref().unwrap_or("");
        assert!(!live_details.contains("Answer:"), "must not duplicate error as Answer: {live_details}");
        assert!(live_details.contains("Error: target-closed"), "{live_details}");

        let hint = "Conversation 'conv_ephem' used ephemeral retention and permanently auto-closed.";
        let replay_failed = event_model::ToolCall::new(event_model::ToolCallId::new("s-replay"), "conversation_send")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Failed)
            .raw_input(Some(serde_json::json!({
                "targetId": "conv_ephem",
                "content": "Apply patch"
            })))
            .raw_output(Some(serde_json::json!({
                "error": {
                    "code": "target-closed",
                    "message": hint,
                    "details": {
                        "conversationId": "conv_ephem",
                        "retention": "ephemeral",
                        "canAsk": true,
                        "hint": hint
                    }
                }
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(replay_block)) =
            tool_call_to_block(&replay_failed, None)
        else {
            panic!("expected communication row");
        };
        assert_eq!(replay_block.summary, "Failed");
        assert_eq!(replay_block.error.as_deref(), Some(hint));
        let replay_details = replay_block.output.as_deref().unwrap_or("");
        assert!(!replay_details.contains("Answer:"), "must not render Answer on failure: {replay_details}");
        assert!(replay_details.contains(hint), "{replay_details}");

        // Verify actual rendered BlockContent::output in BOTH Collapsed and Expanded modes never renders `A:`.
        use crate::appearance::AppearanceConfig;
        use crate::scrollback::block::BlockContent;
        use crate::scrollback::state::ScrollbackState;
        for (label, blk, expected_err) in [
            ("live", live_block, "target-closed"),
            ("replay", replay_block, hint),
        ] {
            let mut sb = ScrollbackState::new();
            sb.push_block(RenderBlock::ToolCall(ToolCallBlock::Other(blk)));
            for expanded in [false, true] {
                if expanded {
                    sb.set_selected(Some(0));
                    sb.expand_selected();
                }
                let entry = sb.entry(0).unwrap();
                let ctx = entry.context(120, &AppearanceConfig::default(), None);
                let rendered = format!("{:?}", entry.block.output(&ctx));
                assert!(
                    !rendered.contains("\"A: \""),
                    "{label} (expanded={expanded}) rendered duplicate A: line: {rendered}"
                );
                assert!(
                    rendered.contains(expected_err),
                    "{label} (expanded={expanded}) missing error text {expected_err}: {rendered}"
                );
            }
        }

        let search_skills = event_model::ToolCall::new(event_model::ToolCallId::new("s1"), "search_skills")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({"query": "firmware"})));
        let RenderBlock::ToolCall(ToolCallBlock::Other(sblock)) =
            tool_call_to_block(&search_skills, None)
        else {
            panic!("expected search_skills system row");
        };
        assert!(sblock.is_system_action());
        assert_eq!(sblock.name, "Search skills: firmware");

        let recall = event_model::ToolCall::new(event_model::ToolCallId::new("r1"), "recall_context")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({"query": "auth token flow"})))
            .raw_output(Some(serde_json::json!({
                "mode": "search",
                "status": "ok",
                "query": "auth token flow",
                "totalMatched": 7,
                "hits": [{"unitId": "u_1"}, {"unitId": "u_4"}],
                "hasMore": true,
                "nextCursor": "rc1.cursor"
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(rblock)) = tool_call_to_block(&recall, None)
        else {
            panic!("expected recall_context system row");
        };
        assert!(rblock.is_system_action());
        assert_eq!(rblock.name, "Recall context: auth token flow");
        assert_eq!(rblock.summary, "2 of 7 results");
        assert_eq!(
            system_tool_activity_description(&recall).as_deref(),
            Some("Searching compacted context")
        );

        let recall_no_history =
            event_model::ToolCall::new(event_model::ToolCallId::new("r1b"), "recall_context")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({"query": "legacy"})))
                .raw_output(Some(serde_json::json!({
                    "mode": "search",
                    "status": "no_compacted_history",
                    "query": "legacy",
                    "totalMatched": 0,
                    "hits": [],
                    "hasMore": false
                })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(rnh)) =
            tool_call_to_block(&recall_no_history, None)
        else {
            panic!("expected recall_context no-history row");
        };
        assert_eq!(rnh.summary, "No compacted history");

        let recall_range =
            event_model::ToolCall::new(event_model::ToolCallId::new("r2"), "recall_context")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({
                    "startUnitId": "u_2",
                    "endUnitId": "u_8",
                    "detail": "full"
                })))
                .raw_output(Some(serde_json::json!({
                    "mode": "range",
                    "detail": "full",
                    "units": [{"unitId": "u_2"}, {"unitId": "u_3"}],
                    "hasMore": true,
                    "nextStartUnitId": "u_4",
                    "remainingUnits": 5
                })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(rr_block)) =
            tool_call_to_block(&recall_range, None)
        else {
            panic!("expected recall_context range row");
        };
        assert!(rr_block.is_system_action());
        assert_eq!(rr_block.name, "Recall context · u_2..u_8");
        assert_eq!(rr_block.summary, "2 of 7 units · full");
        assert_eq!(
            system_tool_activity_description(&recall_range).as_deref(),
            Some("Reading compacted units")
        );

        let recall_slice_pending =
            event_model::ToolCall::new(event_model::ToolCallId::new("r3p"), "recall_context")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::InProgress)
                .raw_input(Some(serde_json::json!({
                    "messageIndex": 14,
                    "offset": 2048
                })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(rsp_block)) =
            tool_call_to_block(&recall_slice_pending, None)
        else {
            panic!("expected pending recall_context message_slice row");
        };
        assert_eq!(rsp_block.name, "Recall context · msg #14");
        assert_eq!(rsp_block.summary, "Recalling from 2.0 KB");
        assert_eq!(
            system_tool_activity_description(&recall_slice_pending).as_deref(),
            Some("Reading compacted message")
        );

        let recall_slice_done =
            event_model::ToolCall::new(event_model::ToolCallId::new("r3"), "recall_context")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({
                    "messageIndex": 14,
                    "offset": 2048
                })))
                .raw_output(Some(serde_json::json!({
                    "mode": "message_slice",
                    "messageIndex": 14,
                    "role": "tool",
                    "name": "bash",
                    "callId": "call_bash_1",
                    "callRef": "call_ref_bash_1",
                    "offset": 2048,
                    "nextOffset": 6144,
                    "totalBytes": 12288,
                    "done": false,
                    "text": "exact unescaped slice line"
                })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(rs_block)) =
            tool_call_to_block(&recall_slice_done, None)
        else {
            panic!("expected completed recall_context message_slice row");
        };
        // Tool message's callId in raw_output must NOT be treated as an argument-slice callId.
        assert_eq!(rs_block.name, "Recall context · msg #14");
        assert_eq!(rs_block.summary, "2.0 KB–6.0 KB / 12.0 KB");
        assert_eq!(rs_block.output.as_deref(), Some("exact unescaped slice line"));

        let recall_arg_slice =
            event_model::ToolCall::new(event_model::ToolCallId::new("r4"), "recall_context")
                .kind(event_model::ToolKind::Other)
                .status(event_model::ToolCallStatus::Completed)
                .raw_input(Some(serde_json::json!({
                    "messageIndex": 13,
                    "callId": "call_edit_1"
                })))
                .raw_output(Some(serde_json::json!({
                    "mode": "message_slice",
                    "messageIndex": 13,
                    "role": "assistant",
                    "callId": "call_edit_1",
                    "callRef": "call_ref_edit_1",
                    "oversized": true,
                    "offset": 0,
                    "nextOffset": 0,
                    "totalBytes": 524288,
                    "done": true,
                    "text": ""
                })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(ra_block)) =
            tool_call_to_block(&recall_arg_slice, None)
        else {
            panic!("expected recall_context argument-slice row");
        };
        assert_eq!(ra_block.name, "Recall context · msg #13 (call_edit_1)");
        assert_eq!(ra_block.summary, "Oversized arguments");

        let search_tools = event_model::ToolCall::new(event_model::ToolCallId::new("st1"), "search_tools")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({"query": "linear"})));
        assert!(matches!(
            tool_call_to_block(&search_tools, None),
            RenderBlock::ToolCall(ToolCallBlock::IntegrationSearch(_))
        ));

        let use_tool = event_model::ToolCall::new(event_model::ToolCallId::new("ut1"), "use_tool")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({"tool_name": "linear__list_issues"})));
        assert!(matches!(
            tool_call_to_block(&use_tool, None),
            RenderBlock::ToolCall(ToolCallBlock::UseTool(_))
        ));

        let ask_user = event_model::ToolCall::new(event_model::ToolCallId::new("au1"), "ask_user")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Pending)
            .raw_input(Some(serde_json::json!({"question": "Proceed with deploy?"})));
        let RenderBlock::ToolCall(ToolCallBlock::Other(aublock)) =
            tool_call_to_block(&ask_user, None)
        else {
            panic!("expected ask_user system row");
        };
        assert!(aublock.is_system_action());
        assert_eq!(aublock.name, "Ask user: Proceed with deploy?");
        assert_eq!(aublock.summary, "Waiting");
    }

    #[test]
    fn read_artifact_renders_as_foldable_artifact_with_byte_range_and_slice_text() {
        let tc = event_model::ToolCall::new(event_model::ToolCallId::new("ra1"), "read_artifact")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "artifactRef": "art_0123456789abcdef",
                "offset": 1024
            })))
            .raw_output(Some(serde_json::json!({
                "artifactRef": "art_0123456789abcdef",
                "artifactSource": "cargo test output",
                "text": "test result: ok. 42 passed",
                "nextOffset": 2048,
                "totalBytes": 4096,
                "done": false
            })));
        let block = tool_call_to_block(&tc, None);
        let RenderBlock::ToolCall(ref tool_block) = block else {
            panic!("expected tool call block");
        };
        assert_eq!(
            tool_block.verb_group_kind(),
            Some(crate::scrollback::blocks::tool::VerbGroupKind::Artifact)
        );
        let ToolCallBlock::Other(ref other) = *tool_block else {
            panic!("expected OtherToolCallBlock for read_artifact");
        };
        assert!(
            !other.is_system_action(),
            "read_artifact must participate in verb grouping instead of cyan system_action"
        );
        assert_eq!(other.name, "Read artifact · cargo test output");
        assert_eq!(other.summary, "1.0 KB–2.0 KB / 4.0 KB");
        assert_eq!(other.output.as_deref(), Some("test result: ok. 42 passed"));
    }

    #[test]
    fn pending_edit_placeholder_without_raw_input_settles_to_configured_default() {
        use crate::scrollback::types::DisplayMode;

        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();
        assert!(!sb.appearance().scrollback.blocks.edit.expanded_by_default);

        // Initial pending placeholder carries no raw_input yet — must not stick Expanded.
        let pending_tc = event_model::ToolCall::new(event_model::ToolCallId::new("e1"), "edit_file")
            .kind(event_model::ToolKind::Edit)
            .status(event_model::ToolCallStatus::Pending);
        tracker.handle_update(event_model::SessionUpdate::ToolCall(pending_tc), &meta(), &mut sb);

        // Completed update delivers the file path + diff content.
        let completed_fields = event_model::ToolCallUpdateFields::new()
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "file_path": "src/lib.rs",
                "old_string": "old",
                "new_string": "new"
            })));
        let completed_update =
            event_model::ToolCallUpdate::new(event_model::ToolCallId::new("e1"), completed_fields);
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(completed_update),
            &meta(),
            &mut sb,
        );

        let edit_entry = (0..sb.len())
            .filter_map(|i| sb.get(i))
            .find(|e| matches!(e.block, RenderBlock::ToolCall(ToolCallBlock::Edit(_))))
            .expect("edit entry present");
        assert_eq!(
            edit_entry.display_mode,
            DisplayMode::Collapsed,
            "settled Edit must honor edit.expanded_by_default = false instead of sticking Expanded"
        );
    }

    #[test]
    fn async_react_lifecycle_meta_updates_activity_priority_and_cancelled_display() {
        let mut tracker = StreamUpdateTracker::new();
        let mut sb = ScrollbackState::new();

        let make_meta = |lifecycle: &str| {
            let mut m = event_model::Meta::new();
            m.insert(
                "grow/tool".into(),
                serde_json::json!({ "name": "bash", "lifecycle": lifecycle }),
            );
            m
        };

        // 1. Queued tool shows "Queued: ..." in activity.
        let queued = event_model::ToolCall::new(event_model::ToolCallId::new("call:q1"), "bash")
            .kind(event_model::ToolKind::Execute)
            .status(event_model::ToolCallStatus::Pending)
            .raw_input(Some(serde_json::json!({ "command": "cargo test" })))
            .meta(Some(make_meta("queued")));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(queued), &meta(), &mut sb);
        assert!(matches!(
            tracker.activity(),
            Some(TurnActivity::ToolRunning {
                description: Some(ref d),
                ..
            }) if d.starts_with("Queued: ")
        ));

        // 2. Actively running tool outranks queued tool in spinner priority.
        let running = event_model::ToolCall::new(event_model::ToolCallId::new("call:r1"), "bash")
            .kind(event_model::ToolKind::Execute)
            .status(event_model::ToolCallStatus::InProgress)
            .raw_input(Some(serde_json::json!({ "command": "git status" })))
            .meta(Some(make_meta("running")));
        tracker.handle_update(event_model::SessionUpdate::ToolCall(running), &meta(), &mut sb);
        assert!(matches!(
            tracker.activity(),
            Some(TurnActivity::ToolRunning { ref title, .. }) if title == "git status"
        ));

        // 3. Running tool transitions to Backgrounded, then Cancelled (not-executed) via meta on ToolCallUpdate.
        let bg_update = event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new("call:r1"),
            event_model::ToolCallUpdateFields::new().status(Some(event_model::ToolCallStatus::InProgress)),
        )
        .meta(Some(make_meta("backgrounded")));
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(bg_update),
            &meta(),
            &mut sb,
        );

        let cancel_update = event_model::ToolCallUpdate::new(
            event_model::ToolCallId::new("call:r1"),
            event_model::ToolCallUpdateFields::new().status(Some(event_model::ToolCallStatus::Failed)),
        )
        .meta(Some(make_meta("cancelled")));
        tracker.handle_update(
            event_model::SessionUpdate::ToolCallUpdate(cancel_update),
            &meta(),
            &mut sb,
        );

        let cancelled_exec = (0..sb.len())
            .filter_map(|i| sb.get(i))
            .find_map(|e| match &e.block {
                RenderBlock::ToolCall(ToolCallBlock::Execute(b)) if b.command == "git status" => {
                    Some(b)
                }
                _ => None,
            })
            .expect("cancelled execute block present");
        assert_eq!(
            cancelled_exec.error.as_deref(),
            Some("Cancelled"),
            "not-executed tool must show Cancelled rather than generic Command failed"
        );
    }

    #[test]
    fn direct_v3_mcp_tool_call_routes_to_use_tool_with_direct_args_and_mcp_verb_group() {
        let tc = event_model::ToolCall::new(event_model::ToolCallId::new("mcp-1"), "mcp__atlas__project")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "action": "open",
                "path": "/work/linux"
            })))
            .raw_output(Some(serde_json::json!({
                "ok": true,
                "active_project": "/work/linux",
                "db_path": "/work/linux/.atlas/atlas.db",
                "error": null
            })));

        let block = tool_call_to_block(&tc, Some(Path::new("/work/linux")));
        let RenderBlock::ToolCall(ToolCallBlock::UseTool(ut)) = block else {
            panic!("expected ToolCallBlock::UseTool for direct mcp__* tool, got {block:?}");
        };
        assert_eq!(ut.tool_name, "mcp__atlas__project");
        assert!(ut.input_args.iter().any(|(k, v)| k == "action" && v == "open"));
        assert!(ut.input_args.iter().any(|(k, v)| k == "path" && v == "/work/linux"));
        assert!(ut.output.as_deref().unwrap_or("").contains("active_project"));
        assert_eq!(
            ToolCallBlock::UseTool(ut).verb_group_kind(),
            Some(crate::scrollback::blocks::tool::VerbGroupKind::McpCall)
        );
    }

    #[test]
    fn builtin_workspace_and_system_control_tools_follow_layered_routing_and_keep_args() {
        // 1. list_dir routes to ListDir even if ToolKind::Search was inferred.
        let list_dir_tc = event_model::ToolCall::new(event_model::ToolCallId::new("ld-1"), "list_dir")
            .kind(event_model::ToolKind::Search)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({ "target_directory": "/work/repo/src" })))
            .content(vec![event_model::ToolCallContent::from("main.rs\nlib.rs")]);
        let RenderBlock::ToolCall(ToolCallBlock::ListDir(ld)) =
            tool_call_to_block(&list_dir_tc, Some(Path::new("/work/repo")))
        else {
            panic!("expected ListDirToolCallBlock for list_dir");
        };
        assert_eq!(ld.path, "src");
        assert!(ld.output.contains("main.rs"));

        // 2. lsp routes to structured LSP row with location summary & input_args.
        let lsp_tc = event_model::ToolCall::new(event_model::ToolCallId::new("lsp-1"), "lsp")
            .kind(event_model::ToolKind::Search)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "operation": "goToDefinition",
                "file_path": "/work/repo/src/lib.rs",
                "line": 9,
                "character": 4
            })))
            .content(vec![event_model::ToolCallContent::from("src/defs.rs:42:1")]);
        let RenderBlock::ToolCall(ToolCallBlock::Other(lsp_b)) =
            tool_call_to_block(&lsp_tc, Some(Path::new("/work/repo")))
        else {
            panic!("expected structured OtherToolCallBlock for lsp");
        };
        assert_eq!(lsp_b.name, "LSP: goToDefinition");
        assert_eq!(lsp_b.summary, "src/lib.rs:10:5");
        assert!(!lsp_b.is_system_action());
        assert!(lsp_b.input_args.iter().any(|(k, v)| k == "operation" && v == "goToDefinition"));

        // 3. Direct v3 `write` gets "Creating " prefix.
        let write_tc = event_model::ToolCall::new(event_model::ToolCallId::new("w-1"), "write")
            .kind(event_model::ToolKind::Edit)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "file_path": "src/new.rs",
                "content": "fn main() {}\n"
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Edit(edit_b)) =
            tool_call_to_block(&write_tc, None)
        else {
            panic!("expected EditToolCallBlock for write");
        };
        assert_eq!(edit_b.prefix, "Creating ");

        // 4. Tier 2 system-control tools: plan_control, monitor, create_goal.
        let plan_tc = event_model::ToolCall::new(event_model::ToolCallId::new("p-1"), "plan_control")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "action": "submit",
                "plan": "# Plan\n1. Fix bug"
            })));
        let plan_block = tool_call_to_block(&plan_tc, None);
        assert!(plan_block.is_plan_control_tool());
        let RenderBlock::ToolCall(ToolCallBlock::Other(plan_b)) = plan_block else {
            panic!("expected OtherToolCallBlock for plan_control");
        };
        assert_eq!(plan_b.name, "Plan: submit");
        assert!(plan_b.is_system_action());
        assert!(plan_b.input_args.iter().any(|(k, v)| k == "action" && v == "submit"));
        assert!(plan_b.input_args.iter().any(|(k, v)| k == "plan" && v.contains("Fix bug")));

        let monitor_tc = event_model::ToolCall::new(event_model::ToolCallId::new("m-1"), "monitor")
            .kind(event_model::ToolKind::Other)
            .status(event_model::ToolCallStatus::Completed)
            .raw_input(Some(serde_json::json!({
                "description": "Watch cargo check",
                "command": "cargo check",
                "persistent": true
            })));
        let RenderBlock::ToolCall(ToolCallBlock::Other(mon_b)) =
            tool_call_to_block(&monitor_tc, None)
        else {
            panic!("expected OtherToolCallBlock for monitor");
        };
        assert_eq!(mon_b.name, "Monitor: Watch cargo check");
        assert_eq!(mon_b.summary, "Persistent");
        assert!(mon_b.is_system_action());
        assert!(mon_b.input_args.iter().any(|(k, v)| k == "command" && v == "cargo check"));
    }

    #[test]
    fn interjection_seals_active_sampling_attempt_against_late_thinking_deltas() {
        let mut tracker = StreamUpdateTracker::new();
        let mut scrollback = ScrollbackState::new();

        let meta_req1 = NotificationMeta {
            sampling_request_id: Some("req-1".to_owned()),
            sampling_attempt: Some(1),
            ..NotificationMeta::default()
        };
        assert!(tracker.handle_update(
            event_model::SessionUpdate::AgentThoughtChunk(event_model::ContentChunk::new(
                event_model::ContentBlock::Text(event_model::TextContent::new(
                    "as a continuation of the reference-front",
                )),
            )),
            &meta_req1,
            &mut scrollback,
        ));
        assert_eq!(scrollback.len(), 1);
        assert!(tracker.current_thinking.is_some());

        // Mid-turn user interjection seals the interrupted request and renders the user bubble.
        tracker.finish_streaming_for_interjection(&mut scrollback);
        scrollback.push_block(RenderBlock::UserPrompt(
            crate::scrollback::blocks::UserPromptBlock::interjection("Focus on the DLL"),
        ));
        assert!(tracker.current_thinking.is_none());
        assert_eq!(scrollback.len(), 2);

        // Late buffered deltas from the aborted (req-1, 1) attempt MUST be dropped and must
        // never create a split Thinking/Agent block below the user prompt bubble.
        assert!(!tracker.handle_update(
            event_model::SessionUpdate::AgentThoughtChunk(event_model::ContentChunk::new(
                event_model::ContentBlock::Text(event_model::TextContent::new("ier ingestion.")),
            )),
            &meta_req1,
            &mut scrollback,
        ));
        assert!(!tracker.handle_update(
            event_model::SessionUpdate::AgentMessageChunk(event_model::ContentChunk::new(
                event_model::ContentBlock::Text(event_model::TextContent::new("stale output")),
            )),
            &meta_req1,
            &mut scrollback,
        ));
        assert_eq!(scrollback.len(), 2);

        // Fresh post-interrupt request (req-2, 1) renders cleanly below the user prompt bubble.
        let meta_req2 = NotificationMeta {
            sampling_request_id: Some("req-2".to_owned()),
            sampling_attempt: Some(1),
            ..NotificationMeta::default()
        };
        assert!(tracker.handle_update(
            event_model::SessionUpdate::AgentThoughtChunk(event_model::ContentChunk::new(
                event_model::ContentBlock::Text(event_model::TextContent::new("Re-checking the DLL.")),
            )),
            &meta_req2,
            &mut scrollback,
        ));
        assert!(tracker.handle_update(
            event_model::SessionUpdate::AgentMessageChunk(event_model::ContentChunk::new(
                event_model::ContentBlock::Text(event_model::TextContent::new("Here is the DLL analysis.")),
            )),
            &meta_req2,
            &mut scrollback,
        ));
        assert_eq!(scrollback.len(), 4);
        let entry0 = scrollback.get(0).unwrap();
        assert!(!entry0.is_running);
        match &entry0.block {
            RenderBlock::Thinking(t) => {
                assert_eq!(t.text(), "as a continuation of the reference-front");
            }
            other => panic!("expected finished thinking block above interjection, got {other:?}"),
        }
        assert!(matches!(scrollback.get(1).unwrap().block, RenderBlock::UserPrompt(_)));
        match &scrollback.get(2).unwrap().block {
            RenderBlock::Thinking(t) => assert_eq!(t.text(), "Re-checking the DLL."),
            other => panic!("expected fresh thinking block below interjection, got {other:?}"),
        }
        match &scrollback.get(3).unwrap().block {
            RenderBlock::AgentMessage(m) => assert_eq!(m.text(), "Here is the DLL analysis."),
            other => panic!("expected fresh agent message below interjection, got {other:?}"),
        }
    }

    #[test]
    fn failed_tool_calls_unwrap_errors_are_foldable_and_open_in_viewer() {
        use crate::scrollback::block::BlockContent;
        use crate::scrollback::types::{BlockContext, DisplayMode};
        use crate::views::block_viewer::BlockViewerPane;

        let render_expanded_text = |block: &RenderBlock| -> String {
            let ctx = BlockContext {
                mode: DisplayMode::Expanded,
                is_running: false,
                width: 100,
                raw: false,
                max_lines: None,
                appearance: Default::default(),
                is_selected: false,
                cwd: None,
            };
            block
                .output(&ctx)
                .lines
                .iter()
                .map(|l| l.content.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };

        let cases: Vec<(&str, event_model::ToolCall, &str)> = vec![
            (
                "get_goal",
                event_model::ToolCall::new("goal-1", "get_goal")
                    .kind(event_model::ToolKind::Other)
                    .status(event_model::ToolCallStatus::Failed)
                    .content(vec![event_model::ToolCallContent::from(
                        "No active Goal in this session.",
                    )]),
                "No active Goal in this session.",
            ),
            (
                "read (FileNotFound)",
                event_model::ToolCall::new("r-1", "read_file")
                    .kind(event_model::ToolKind::Read)
                    .status(event_model::ToolCallStatus::Completed)
                    .raw_input(Some(serde_json::json!({ "file_path": "handoffs.md" })))
                    .raw_output(Some(
                        serde_json::to_value(ToolOutput::ReadFile(ReadFileOutput::FileNotFound(
                            "File not found: handoffs.md".to_owned(),
                        )))
                        .unwrap(),
                    )),
                "File not found: handoffs.md",
            ),
            (
                "read (Solaris JSON error receipt)",
                event_model::ToolCall::new("r-2", "read_file")
                    .kind(event_model::ToolKind::Read)
                    .status(event_model::ToolCallStatus::Failed)
                    .raw_input(Some(serde_json::json!({ "file_path": "secret.pem" })))
                    .content(vec![event_model::ToolCallContent::from(
                        r#"{"error":{"code":"protected-path-denied","message":"Access denied: protected path"}}"#,
                    )]),
                "Access denied: protected path",
            ),
            (
                "list_dir",
                event_model::ToolCall::new("ld-1", "list_dir")
                    .kind(event_model::ToolKind::Other)
                    .status(event_model::ToolCallStatus::Failed)
                    .raw_input(Some(serde_json::json!({ "target_directory": "missing_dir" })))
                    .content(vec![event_model::ToolCallContent::from(
                        r#"{"error":{"code":"tool-execution-failed","message":"Directory not found: missing_dir"}}"#,
                    )]),
                "Directory not found: missing_dir",
            ),
            (
                "search",
                event_model::ToolCall::new("s-1", "grep_search")
                    .kind(event_model::ToolKind::Search)
                    .status(event_model::ToolCallStatus::Failed)
                    .raw_input(Some(serde_json::json!({ "pattern": "[unclosed" })))
                    .content(vec![event_model::ToolCallContent::from(
                        r#"{"error":{"code":"tool-execution-failed","message":"Invalid regex syntax near '['"}}"#,
                    )]),
                "Invalid regex syntax near '['",
            ),
            (
                "web_fetch",
                event_model::ToolCall::new("wf-1", "web_fetch")
                    .kind(event_model::ToolKind::Fetch)
                    .status(event_model::ToolCallStatus::Failed)
                    .raw_input(Some(serde_json::json!({ "url": "https://example.invalid" })))
                    .content(vec![event_model::ToolCallContent::from(
                        r#"{"error":{"code":"tool-execution-failed","message":"DNS resolution failed for example.invalid"}}"#,
                    )]),
                "DNS resolution failed for example.invalid",
            ),
            (
                "search_tools",
                event_model::ToolCall::new("st-1", "search_tools")
                    .kind(event_model::ToolKind::Other)
                    .status(event_model::ToolCallStatus::Failed)
                    .raw_input(Some(serde_json::json!({ "query": "jira" })))
                    .content(vec![event_model::ToolCallContent::from(
                        r#"{"error":{"code":"tool-execution-failed","message":"Tool index unavailable"}}"#,
                    )]),
                "Tool index unavailable",
            ),
            (
                "edit",
                event_model::ToolCall::new("e-1", "search_replace")
                    .kind(event_model::ToolKind::Edit)
                    .status(event_model::ToolCallStatus::Failed)
                    .raw_input(Some(serde_json::json!({ "file_path": "src/lib.rs" })))
                    .content(vec![event_model::ToolCallContent::from(
                        r#"{"error":{"code":"protected-path-denied","message":"Refused write to protected file"}}"#,
                    )]),
                "Refused write to protected file",
            ),
            (
                "execute (empty stdout exit code 1)",
                event_model::ToolCall::new("x-1", "bash")
                    .kind(event_model::ToolKind::Execute)
                    .status(event_model::ToolCallStatus::Failed)
                    .raw_input(Some(serde_json::json!({ "command": "false" })))
                    .raw_output(Some(
                        serde_json::to_value(ToolOutput::Bash(BashOutput {
                            output: Vec::new(),
                            output_for_prompt: String::new(),
                            exit_code: 1,
                            command: "false".to_owned(),
                            truncated: false,
                            signal: None,
                            timed_out: false,
                            description: None,
                            current_dir: String::new(),
                            output_file: String::new(),
                            total_bytes: 0,
                            output_delta: None,
                            was_bare_echo: false,
                        }))
                        .unwrap(),
                    )),
                "exit code 1",
            ),
        ];

        for (label, tc, expected_err) in cases {
            let block = tool_call_to_block(&tc, None);
            assert!(
                block.is_foldable(),
                "{label}: failed tool call must be foldable so double-click reveals the error"
            );
            let expanded = render_expanded_text(&block);
            assert!(
                expanded.contains(expected_err),
                "{label}: expanded output should contain {expected_err:?}, got:\n{expanded}"
            );
            let entry = crate::scrollback::entry::ScrollbackEntry::new(block);
            assert!(
                BlockViewerPane::for_entry(&entry).is_some(),
                "{label}: detail viewer must open for failed tool call"
            );
        }
    }
}
