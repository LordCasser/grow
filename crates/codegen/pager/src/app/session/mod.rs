//! Agent business types.
//!
//! Pure data types for agent session management. No UI or rendering logic.
//! The view-model that combines these with UI state is [`super::agent_view::AgentView`].
pub(crate) mod activity;

use crate::stream::meta::NotificationMeta;
use crate::stream::model_state::{ModelState, parse_reasoning_effort_meta};
use crate::stream::tracker::{StreamUpdateTracker, TurnActivity};
use crate::app::subagent::SubagentInfo;
use crate::event_model;
use crate::scrollback::EntryId;
use crate::scrollback::state::ScrollbackState;
use client_support::tokens::{free_tokens, usage_percentage_u8};
use grow_runtime::queue::DraftQueueItem;
use grow_runtime::types::{ContextInfo, ModelId, PromptUsage};
use grow_runtime::{PermissionMode, ReasoningEffort};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};
use unicode_width::UnicodeWidthStr;

/// Separator used when merging consecutive plain queued prompts into one turn.
pub const QUEUE_TEXT_SEPARATOR: &str = "\n\n";

/// MCP server initialization progress.
#[derive(Debug, Clone)]
pub struct McpInitProgress {
    pub total: u32,
    pub connected: u32,
    pub started_at: Instant,
}

impl McpInitProgress {
    pub const SEED_EXPIRE: Duration = Duration::from_secs(30);

    pub fn is_visible(&self) -> bool {
        self.total > 0 || self.started_at.elapsed() < Self::SEED_EXPIRE
    }
}

/// Single per-session projection of the runtime's authoritative `DraftQueue`
/// merged with any unconfirmed client-side optimistic echoes keyed by `prompt_id`.
#[derive(Debug, Default, Clone)]
pub(crate) struct ServerQueueProjection {
    /// Merged queue items in display/drain order: authoritative server snapshot
    /// items first, followed by still-unconfirmed optimistic echoes.
    items: Vec<DraftQueueItem>,
    /// Client `prompt_id`s currently present in `items` solely as unconfirmed
    /// optimistic echoes awaiting `QueueUpdated`, `UserPromptAccepted`,
    /// `TurnStarted`, or `PromptResponse(Err)`.
    unconfirmed_ids: HashSet<String>,
    /// Prompt ID of an unconfirmed optimistic echo for which the user already
    /// triggered "Send now"; promoted to `Effect::QueueInterject` once an
    /// authoritative `QueueUpdated` / live `Snapshot` confirms its version.
    send_now_awaiting_confirm: Option<String>,
}

impl ServerQueueProjection {
    pub(crate) fn items(&self) -> &[DraftQueueItem] {
        &self.items
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn contains(&self, id: &str) -> bool {
        self.items.iter().any(|entry| entry.id == id)
    }

    pub(crate) fn find(&self, id: &str) -> Option<&DraftQueueItem> {
        self.items.iter().find(|entry| entry.id == id)
    }

    pub(crate) fn has_non_running(&self, running_prompt_id: Option<&str>) -> bool {
        self.items
            .iter()
            .any(|entry| Some(entry.id.as_str()) != running_prompt_id)
    }

    pub(crate) fn is_unconfirmed(&self, prompt_id: &str) -> bool {
        self.unconfirmed_ids.contains(prompt_id)
    }

    /// Push a client-side optimistic echo for an in-flight immediate send.
    pub(crate) fn push_optimistic(
        &mut self,
        prompt_id: impl Into<String>,
        text: impl Into<String>,
    ) {
        let prompt_id = prompt_id.into();
        if self.items.iter().any(|entry| entry.id == prompt_id) {
            return;
        }
        self.items.push(DraftQueueItem {
            id: prompt_id.clone(),
            version: 1,
            text: text.into(),
            attachments: Vec::new(),
            skill_information: None,
            held_by_edit_id: None,
        });
        self.unconfirmed_ids.insert(prompt_id);
    }

    /// Park a Send-Now intent against an unconfirmed optimistic echo until
    /// `QueueUpdated` confirms its authoritative server version.
    pub(crate) fn park_send_now(&mut self, prompt_id: String) {
        self.send_now_awaiting_confirm = Some(prompt_id);
    }

    /// Reconcile an authoritative `RuntimeEvent::QueueUpdated` snapshot,
    /// retaining still-unconfirmed optimistic echoes at the tail and returning
    /// any parked Send-Now `(id, version)` that just became confirmed.
    pub(crate) fn apply_server_update(
        &mut self,
        server_items: Vec<DraftQueueItem>,
        running_prompt_id: Option<&str>,
    ) -> Option<(String, u64)> {
        let interject = self.resolve_parked_send_now(&server_items, running_prompt_id);
        let surviving_unconfirmed: Vec<DraftQueueItem> = self
            .items
            .drain(..)
            .filter(|entry| {
                self.unconfirmed_ids.contains(&entry.id)
                    && running_prompt_id != Some(entry.id.as_str())
                    && !server_items.iter().any(|item| item.id == entry.id)
            })
            .collect();
        self.unconfirmed_ids = surviving_unconfirmed
            .iter()
            .map(|entry| entry.id.clone())
            .collect();
        self.items = server_items;
        self.items.extend(surviving_unconfirmed);
        interject
    }

    /// Replace the authoritative queue items directly (clears optimistic state).
    pub(crate) fn replace_authoritative(&mut self, server_items: Vec<DraftQueueItem>) {
        self.items = server_items;
        self.unconfirmed_ids.clear();
        self.send_now_awaiting_confirm = None;
    }

    /// Retire an item (typically an optimistic echo or just-accepted draft) by
    /// `prompt_id`. Returns `true` if `items` changed.
    pub(crate) fn retire(&mut self, prompt_id: &str) -> bool {
        self.unconfirmed_ids.remove(prompt_id);
        if self.send_now_awaiting_confirm.as_deref() == Some(prompt_id) {
            self.send_now_awaiting_confirm = None;
        }
        let before = self.items.len();
        self.items.retain(|entry| entry.id != prompt_id);
        self.items.len() != before
    }

    pub(crate) fn clear(&mut self) {
        self.items.clear();
        self.unconfirmed_ids.clear();
        self.send_now_awaiting_confirm = None;
    }

    fn resolve_parked_send_now(
        &mut self,
        server_items: &[DraftQueueItem],
        running_prompt_id: Option<&str>,
    ) -> Option<(String, u64)> {
        let awaiting = self.send_now_awaiting_confirm.as_deref()?;
        if running_prompt_id == Some(awaiting) {
            self.send_now_awaiting_confirm = None;
            return None;
        }
        if let Some(confirmed) = server_items.iter().find(|item| item.id == awaiting) {
            let resolved = (confirmed.id.clone(), confirmed.version);
            self.send_now_awaiting_confirm = None;
            return Some(resolved);
        }
        if !self.unconfirmed_ids.contains(awaiting) {
            self.send_now_awaiting_confirm = None;
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn items_mut(&mut self) -> &mut Vec<DraftQueueItem> {
        &mut self.items
    }

    #[cfg(test)]
    pub(crate) fn mark_unconfirmed_for_test(&mut self, prompt_id: impl Into<String>) {
        self.unconfirmed_ids.insert(prompt_id.into());
    }

    #[cfg(test)]
    pub(crate) fn unconfirmed_count(&self) -> usize {
        self.unconfirmed_ids.len()
    }
}

/// Unique local identifier for an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentId(pub usize);

/// Whether a queue entry is a regular prompt or a slash command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEntryKind {
    Prompt,
    Command,
    BashCommand,
}

impl QueueEntryKind {
    pub fn as_label(&self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Command => "command",
            Self::BashCommand => "bash_command",
        }
    }
}

/// An entry waiting in the local queue to be sent to the agent.
#[derive(Debug, Clone)]
pub struct QueuedPrompt {
    pub id: u64,
    pub prompt_id: Option<String>,
    pub expected_turn_id: Option<String>,
    pub text: String,
    pub kind: QueueEntryKind,
    pub wire_blocks: Option<Vec<event_model::ContentBlock>>,
    pub images: Vec<crate::prompt_images::PastedImage>,
    pub requires_review: bool,
    pub display_as_skill: bool,
    pub skill_token_ranges: Vec<std::ops::Range<usize>>,
    pub chip_elements: Vec<ChipElement>,
    pub combined_texts: Vec<String>,
}

impl QueuedPrompt {
    pub fn plain(id: u64, text: impl Into<String>, kind: QueueEntryKind) -> Self {
        Self {
            id,
            prompt_id: None,
            expected_turn_id: None,
            text: text.into(),
            kind,
            wire_blocks: None,
            images: Vec::new(),
            requires_review: false,
            display_as_skill: false,
            skill_token_ranges: Vec::new(),
            chip_elements: Vec::new(),
            combined_texts: Vec::new(),
        }
    }

    pub fn wire_matches_display(&self) -> bool {
        match self.wire_blocks.as_deref() {
            None => true,
            Some([event_model::ContentBlock::Text(t)]) => t.text == self.text,
            Some(_) => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentCommand {
    Compact,
    CreateWorktree,
    RestoreWorktree,
    RestoreCode,
    ForkSession,
    CloseSession,
}

impl AgentCommand {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Compact => "Compacting",
            Self::CreateWorktree => "Creating worktree",
            Self::RestoreWorktree => "Restoring session in worktree",
            Self::RestoreCode => "Restoring code",
            Self::ForkSession => "Forking session",
            Self::CloseSession => "Closing session",
        }
    }

    pub fn command_text(&self) -> &'static str {
        match self {
            Self::Compact => "/compact",
            Self::CreateWorktree => "worktree",
            Self::RestoreWorktree => "worktree",
            Self::RestoreCode => "restore",
            Self::ForkSession => "fork",
            Self::CloseSession => "close",
        }
    }
}

pub const BG_TASK_MAX_STDOUT: usize = 10 * 1024 * 1024;
pub const PENDING_KILL_TIMEOUT_SECS: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BgTaskStatus {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone)]
pub struct BgTaskState {
    pub task_id: String,
    pub tool_call_id: String,
    pub command: String,
    pub description: Option<String>,
    pub cwd: String,
    pub output_file: String,
    pub status: BgTaskStatus,
    pub start_time: SystemTime,
    pub end_time: Option<SystemTime>,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub stdout: String,
    pub stdout_line_count: usize,
    pub truncated: bool,
    pub pending_kill: bool,
    pub kill_requested_at: Option<Instant>,
    pub scrollback_entry_id: Option<crate::scrollback::entry::EntryId>,
    pub is_monitor: bool,
    pub restored_from_replay: bool,
}

impl BgTaskState {
    pub fn elapsed(&self) -> Duration {
        let end = self.end_time.unwrap_or_else(SystemTime::now);
        end.duration_since(self.start_time)
            .unwrap_or(Duration::ZERO)
    }

    pub fn elapsed_at(&self, now: SystemTime) -> Duration {
        self.end_time
            .unwrap_or(now)
            .duration_since(self.start_time)
            .unwrap_or(Duration::ZERO)
    }

    pub fn set_stdout(&mut self, new_stdout: String) {
        if new_stdout.len() <= BG_TASK_MAX_STDOUT {
            self.stdout = new_stdout;
        } else {
            let end =
                crate::render::line_utils::floor_char_boundary(&new_stdout, BG_TASK_MAX_STDOUT);
            self.stdout = new_stdout[..end].to_string();
            self.truncated = true;
        }
        self.stdout_line_count = self.stdout.lines().count();
    }

    pub fn append_stdout(&mut self, chunk: &str) {
        if !self.stdout.is_empty() {
            self.stdout.push('\n');
        }
        self.stdout.push_str(chunk);
        if self.stdout.len() > BG_TASK_MAX_STDOUT {
            let want_start = self.stdout.len() - BG_TASK_MAX_STDOUT;
            let mut start = want_start;
            while start < self.stdout.len() && !self.stdout.is_char_boundary(start) {
                start += 1;
            }
            self.stdout = self.stdout[start..].to_string();
            self.truncated = true;
        }
        self.stdout_line_count = self.stdout.lines().count();
    }

    /// Build a synthetic `RenderBlock::BgTask` entry from this task's live
    /// state so `BlockViewerPane` can render its preamble and copy metadata
    /// even when v3 emits no separate scrollback entry for the task.
    pub fn to_scrollback_entry(&self) -> crate::scrollback::entry::ScrollbackEntry {
        let block = match self.status {
            BgTaskStatus::Running => {
                crate::scrollback::blocks::BgTaskBlock::started(&self.command, &self.task_id)
            }
            BgTaskStatus::Done => crate::scrollback::blocks::BgTaskBlock::completed(
                &self.command,
                &self.task_id,
                self.elapsed(),
            ),
            BgTaskStatus::Failed => crate::scrollback::blocks::BgTaskBlock::failed(
                &self.command,
                &self.task_id,
                self.elapsed(),
                self.exit_code,
                self.signal.clone(),
            ),
        }
        .with_description(self.description.clone());
        let mut entry = crate::scrollback::entry::ScrollbackEntry::new(
            crate::scrollback::block::RenderBlock::BgTask(block),
        );
        entry.is_running = self.status == BgTaskStatus::Running;
        entry
    }

    /// Refresh `stdout` from `self.output_file`, bounding reads to the trailing
    /// `BG_TASK_MAX_STDOUT` bytes. Returns `true` if `stdout` or `truncated`
    /// changed.
    pub fn refresh_stdout_from_file(&mut self) -> bool {
        use std::io::{Read, Seek, SeekFrom};

        if self.output_file.is_empty() {
            return false;
        }
        let Ok(mut file) = std::fs::File::open(&self.output_file) else {
            return false;
        };
        let Ok(meta) = file.metadata() else {
            return false;
        };
        let file_len = meta.len();
        if file_len == 0 {
            return false;
        }
        let max_bytes = BG_TASK_MAX_STDOUT as u64;
        let seek_offset = file_len.saturating_sub(max_bytes);
        if seek_offset > 0 && file.seek(SeekFrom::Start(seek_offset)).is_err() {
            return false;
        }
        let mut buf = Vec::with_capacity((file_len - seek_offset).min(max_bytes) as usize);
        if file.take(max_bytes).read_to_end(&mut buf).is_err() {
            return false;
        }
        let mut start = 0usize;
        if seek_offset > 0 {
            // Skip any UTF-8 continuation bytes left over from seeking mid-codepoint.
            while start < buf.len() && (buf[start] & 0xC0) == 0x80 {
                start += 1;
            }
        }
        let new_stdout = String::from_utf8_lossy(&buf[start..]).into_owned();
        let next_truncated = self.truncated || seek_offset > 0;
        if new_stdout == self.stdout && next_truncated == self.truncated {
            return false;
        }
        self.stdout = new_stdout;
        self.stdout_line_count = self.stdout.lines().count();
        self.truncated = next_truncated;
        true
    }
}

#[derive(Debug, Clone)]
pub struct ScheduledTaskInfo {
    pub task_id: String,
    pub prompt: String,
    pub human_schedule: String,
    pub created_at: std::time::Instant,
    pub next_fire_at: Option<String>,
    pub tag: String,
    pub last_subagent_id: Option<String>,
}

/// Token usage breakdown for a long-lived Goal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalTokenUsage {
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub uncached_input_tokens: u64,
    #[serde(default)]
    pub unclassified_input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
}

impl GoalTokenUsage {
    pub fn new(input_tokens: u64, cached_read_tokens: u64, output_tokens: u64) -> Self {
        let cached = cached_read_tokens.min(input_tokens);
        Self {
            cached_input_tokens: cached,
            uncached_input_tokens: input_tokens.saturating_sub(cached),
            unclassified_input_tokens: 0,
            output_tokens,
        }
    }

    pub fn with_cache_read(
        input_tokens: u64,
        cached_read_tokens: Option<u64>,
        output_tokens: u64,
    ) -> Self {
        match cached_read_tokens {
            Some(cached) => Self::new(input_tokens, cached, output_tokens),
            None => Self {
                cached_input_tokens: 0,
                uncached_input_tokens: 0,
                unclassified_input_tokens: input_tokens,
                output_tokens,
            },
        }
    }

    pub fn total(&self) -> i64 {
        self.cached_input_tokens
            .saturating_add(self.uncached_input_tokens)
            .saturating_add(self.unclassified_input_tokens)
            .saturating_add(self.output_tokens)
            .min(i64::MAX as u64) as i64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalDisplayStatus {
    Active,
    Paused,
    Blocked,
    BudgetLimited,
    Complete,
}

impl GoalDisplayStatus {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "active" => Self::Active,
            "paused" => Self::Paused,
            "blocked" => Self::Blocked,
            "budget_limited" => Self::BudgetLimited,
            "complete" => Self::Complete,
            _ => return None,
        })
    }

    pub fn stopped_label(&self) -> &'static str {
        match self {
            Self::Paused => "Paused",
            Self::Blocked => "Blocked",
            Self::Active | Self::BudgetLimited | Self::Complete => "",
        }
    }

    pub fn uses_warning_chip(&self) -> bool {
        matches!(self, Self::Paused | Self::Blocked)
    }
}

#[derive(Debug, Clone)]
pub struct GoalDisplayState {
    pub goal_id: String,
    pub objective: String,
    pub status: GoalDisplayStatus,
    pub token_budget: Option<i64>,
    pub tokens_used: i64,
    pub usage_breakdown: GoalTokenUsage,
    pub usage_incomplete: bool,
    pub elapsed_ms: u64,
    pub created_at: String,
    pub updated_at: String,
    pub status_message: Option<String>,
    pub completion_report: Option<String>,
    pub received_at: std::time::Instant,
    pub elapsed_floor_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InterruptIntent {
    pub pause_goal: bool,
    pub cancel_subagents: bool,
}

impl GoalDisplayState {
    #[cfg(test)]
    pub(crate) fn test_stub() -> Self {
        Self {
            goal_id: "g-test".into(),
            objective: "test goal".into(),
            status: GoalDisplayStatus::Active,
            token_budget: None,
            tokens_used: 0,
            usage_breakdown: Default::default(),
            usage_incomplete: false,
            elapsed_ms: 0,
            created_at: "now".into(),
            updated_at: "now".into(),
            status_message: None,
            completion_report: None,
            received_at: std::time::Instant::now(),
            elapsed_floor_ms: 0,
        }
    }

    pub fn from_runtime_goal(goal: &grow_runtime::GoalState, floor_ms: u64) -> Self {
        let status = match goal.status {
            grow_runtime::GoalStatus::Active => GoalDisplayStatus::Active,
            grow_runtime::GoalStatus::Paused => GoalDisplayStatus::Paused,
            grow_runtime::GoalStatus::Blocked => GoalDisplayStatus::Blocked,
            grow_runtime::GoalStatus::Completed => GoalDisplayStatus::Complete,
        };
        let now = chrono::Utc::now();
        let now_rfc3339 = now.to_rfc3339();
        let created_at = if goal.created_at.trim().is_empty() {
            now_rfc3339.clone()
        } else {
            goal.created_at.clone()
        };
        let updated_at = if goal.updated_at.trim().is_empty() {
            now_rfc3339
        } else {
            goal.updated_at.clone()
        };
        let wall_elapsed_ms = chrono::DateTime::parse_from_rfc3339(&created_at)
            .ok()
            .and_then(|dt| {
                let end = if status == GoalDisplayStatus::Active {
                    now
                } else {
                    chrono::DateTime::parse_from_rfc3339(&updated_at)
                        .ok()
                        .map(|u| u.with_timezone(&chrono::Utc))
                        .unwrap_or(now)
                };
                u64::try_from(end.signed_duration_since(dt.with_timezone(&chrono::Utc)).num_milliseconds()).ok()
            })
            .unwrap_or(0);
        let elapsed_ms = wall_elapsed_ms.max(floor_ms);
        let status_message = goal.blocker.clone().or_else(|| goal.summary.clone());
        let completion_report =
            (goal.status == grow_runtime::GoalStatus::Completed).then(|| goal.summary.clone()).flatten();
        let usage_breakdown = GoalTokenUsage {
            cached_input_tokens: goal.usage.input_cache_hit_tokens,
            uncached_input_tokens: goal.usage.input_cache_miss_tokens,
            unclassified_input_tokens: goal.usage.input_unclassified_tokens,
            output_tokens: goal.usage.output_tokens,
        };
        let tokens_used = goal.usage.total_tokens.min(i64::MAX as u64) as i64;
        Self {
            goal_id: "goal".to_owned(),
            objective: goal.objective.clone(),
            status,
            token_budget: goal.token_budget.map(|b| b.min(i64::MAX as u64) as i64),
            tokens_used,
            usage_breakdown,
            usage_incomplete: false,
            elapsed_ms,
            created_at,
            updated_at,
            status_message,
            completion_report,
            received_at: Instant::now(),
            elapsed_floor_ms: elapsed_ms,
        }
    }

    pub fn live_elapsed_ms_at(&self, now: std::time::Instant) -> u64 {
        let live = if self.status == GoalDisplayStatus::Active {
            self.elapsed_ms
                .saturating_add(now.saturating_duration_since(self.received_at).as_millis() as u64)
        } else {
            self.elapsed_ms
        };
        live.max(self.elapsed_floor_ms)
    }

    pub fn live_elapsed_ms(&self) -> u64 {
        self.live_elapsed_ms_at(std::time::Instant::now())
    }
}

#[derive(Debug, Clone, Default)]
pub enum AgentState {
    #[default]
    Idle,
    TurnSubmitting,
    TurnRunning,
    TurnCancelling,
    CommandRunning {
        command: AgentCommand,
        started_at: Instant,
    },
    CommandCancelling {
        command: AgentCommand,
    },
}

impl AgentState {
    pub fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    pub fn is_turn_running(&self) -> bool {
        matches!(self, Self::TurnSubmitting | Self::TurnRunning)
    }

    pub fn is_turn_submitting(&self) -> bool {
        matches!(self, Self::TurnSubmitting)
    }

    pub fn is_terminal_turn(&self) -> bool {
        matches!(self, Self::TurnRunning | Self::TurnCancelling)
    }

    pub fn is_compact_running(&self) -> bool {
        matches!(
            self,
            Self::CommandRunning {
                command: AgentCommand::Compact,
                ..
            }
        )
    }

    pub fn is_cancelling(&self) -> bool {
        matches!(self, Self::TurnCancelling | Self::CommandCancelling { .. })
    }

    pub fn is_busy(&self) -> bool {
        !self.is_idle()
    }

    pub fn command_in_flight(&self) -> Option<&AgentCommand> {
        match self {
            Self::CommandRunning { command, .. } | Self::CommandCancelling { command } => {
                Some(command)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct FinalizedPrMeta {
    pub(crate) usage: Option<PromptUsage>,
    pub(crate) structured_output: Option<Result<serde_json::Value, String>>,
    pub(crate) error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionControlToken {
    pub(crate) client_id: uuid::Uuid,
    pub(crate) generation: u64,
    pub(crate) sequence: u64,
    pub(crate) dispatch_generation: u64,
}

#[derive(Debug, Clone)]
pub(crate) enum PendingSessionControl {
    Model {
        model_id: ModelId,
        effort: Option<ReasoningEffort>,
        effort_patch: bool,
    },
    Agent {
        agent_name: String,
    },
    Behavior {
        mode: tools::types::BehaviorId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionControlHandoff {
    pub(crate) session_id: String,
    pub(crate) client_id: uuid::Uuid,
    pub(crate) generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sampling: Option<SamplingControlHandoff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agent: Option<NamedControlHandoff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) behavior: Option<BehaviorControlHandoff>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SamplingControlHandoff {
    pub(crate) sequence: u64,
    pub(crate) model_id: String,
    pub(crate) effort: Option<ReasoningEffort>,
    pub(crate) effort_patch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NamedControlHandoff {
    pub(crate) sequence: u64,
    pub(crate) name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BehaviorControlHandoff {
    pub(crate) sequence: u64,
    pub(crate) behavior: tools::types::BehaviorId,
}

#[derive(Debug, Clone)]
struct InFlightSessionControl {
    token: SessionControlToken,
    control: PendingSessionControl,
    needs_dispatch: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionControlCompletion {
    Stale,
    Drained,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BehaviorControlResolution {
    Applied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionControlDomain {
    Sampling,
    Agent,
    Behavior,
}

impl PendingSessionControl {
    fn domain(&self) -> SessionControlDomain {
        match self {
            Self::Model { .. } => SessionControlDomain::Sampling,
            Self::Agent { .. } => SessionControlDomain::Agent,
            Self::Behavior { .. } => SessionControlDomain::Behavior,
        }
    }
}

#[derive(Debug, Default)]
struct SessionControlSlot {
    in_flight: Option<InFlightSessionControl>,
    reconnect_applied_candidate: Option<SessionControlToken>,
}

#[derive(Debug)]
struct SessionControlState {
    client_id: uuid::Uuid,
    generation: u64,
    dispatch_generation: u64,
    next_sequence: u64,
    sampling: SessionControlSlot,
    agent: SessionControlSlot,
    behavior: SessionControlSlot,
}

impl Default for SessionControlState {
    fn default() -> Self {
        Self {
            client_id: uuid::Uuid::new_v4(),
            generation: 0,
            dispatch_generation: 0,
            next_sequence: 0,
            sampling: SessionControlSlot::default(),
            agent: SessionControlSlot::default(),
            behavior: SessionControlSlot::default(),
        }
    }
}

impl SessionControlState {
    fn slot(&self, domain: SessionControlDomain) -> &SessionControlSlot {
        match domain {
            SessionControlDomain::Sampling => &self.sampling,
            SessionControlDomain::Agent => &self.agent,
            SessionControlDomain::Behavior => &self.behavior,
        }
    }

    fn slot_mut(&mut self, domain: SessionControlDomain) -> &mut SessionControlSlot {
        match domain {
            SessionControlDomain::Sampling => &mut self.sampling,
            SessionControlDomain::Agent => &mut self.agent,
            SessionControlDomain::Behavior => &mut self.behavior,
        }
    }

    fn slots(&self) -> [&SessionControlSlot; 3] {
        [&self.sampling, &self.agent, &self.behavior]
    }
}

pub struct AgentSession {
    pub id: AgentId,
    pub session_id: Option<event_model::SessionId>,
    pub models: ModelState,
    pub state: AgentState,
    pub cwd: PathBuf,
    pub(crate) context_state: Option<ContextInfo>,
    pub(crate) session_usage: Option<PromptUsage>,
    pub(crate) goal_state: Option<GoalDisplayState>,
    pub is_worktree: bool,
    pub forked_from: Option<AgentId>,
    pub subagent_sessions: HashMap<String, SubagentInfo>,
    pub pending_prompts: VecDeque<QueuedPrompt>,
    pub(crate) staged_skill_selection: Option<FrozenSkillSelection>,
    pub(crate) next_queue_id: u64,
    pub(crate) permission_mode: PermissionMode,
    pub(crate) pending_permission_count: usize,
    pub(crate) question_pending: bool,
    pending_extensions_fetch: bool,
    mcp_init_progress: Option<McpInitProgress>,
    session_agent_name: Option<String>,
    controls: SessionControlState,
    pub(crate) pending_mode_updates: Vec<event_model::CurrentModeUpdate>,
    live_feedback: Option<(String, crate::scrollback::blocks::UiFeedback)>,
    pending_authoritative_model_change: Option<(String, Option<String>)>,
    pending_authoritative_agent_change: Option<String>,
    agent_metadata_revision: u64,
    pub prompt_history: Vec<String>,
    pub prompt_history_loading: bool,
    pub loading_replay: bool,
    pub(crate) replay_first_applied: Option<String>,
    pub(crate) replay_first_frame: bool,
    pub model_failure_reported: bool,
    pub(crate) tracker: StreamUpdateTracker,
    pub available_commands: Vec<event_model::AvailableCommand>,
    pub available_commands_generation: u64,
    pub available_tools: Option<HashSet<String>>,
    pub user_model_preference: Option<ModelId>,
    pub deferred_model_switch: Option<(ModelId, Option<ReasoningEffort>)>,
    pub(crate) plan_mode_active: bool,
    pub(crate) plan_completed: bool,
    pub(crate) behavior_mode: tools::types::BehaviorId,
    pub(crate) plan_phase: Option<String>,
    pub(crate) deferred_session_mode: Option<tools::types::BehaviorId>,
    pub bg_tasks: BTreeMap<String, BgTaskState>,
    pub bg_tool_call_to_task: HashMap<String, String>,
    pub scheduled_tasks: HashMap<String, ScheduledTaskInfo>,
    pub in_flight_prompt: Option<InFlightPrompt>,
    pub compact_held_prompt: Option<InFlightPrompt>,
    pub current_prompt_id: Option<String>,
    /// Solaris `turn_id` currently bound to `current_prompt_id` on live streaming events.
    pub(crate) active_runtime_turn_id: Option<String>,
    pub turn_start_ms: Option<i64>,
    pub turn_start_ms_prompt: Option<String>,
    pub turn_started_at: Option<Instant>,
    pub first_activity_logged_for: Option<Instant>,
    pub turn_paused_duration: Duration,
    pub turn_paused_wall: Duration,
    pub last_active_at: Option<Instant>,
    pub activity_started_at: Option<Instant>,
    pub(crate) last_activity: Option<TurnActivity>,
    pub(crate) server_queue: ServerQueueProjection,
    pub(crate) attached_as_viewer: bool,
    pub(crate) self_originated_prompt_ids: VecDeque<String>,
    pub(crate) rewound_prompt_ids: VecDeque<String>,
    pub(crate) last_applied_event_seq: Option<u64>,
    pub(crate) last_applied_grow_event_seq: Option<u64>,
    pub(crate) last_seen_event_id: Option<String>,
    pub(crate) replay_live_cursor_seen: bool,
    pub(crate) unexpected_replay_drops: u32,
    pub(crate) replayed_terminal_prompts: HashSet<String>,
    pub(crate) finalized_prompt: Option<String>,
    pub(crate) finalized_pr_meta: Option<FinalizedPrMeta>,
    pub created_via_new: bool,
}

#[derive(Debug, Clone)]
pub struct InFlightPrompt {
    pub prompt_id: Option<String>,
    pub expected_turn_id: Option<String>,
    pub admission_resolved: Option<bool>,
    pub frozen_skill_selection: Option<FrozenSkillSelection>,
    pub text: String,
    pub images: Vec<crate::prompt_images::PastedImage>,
    pub scrollback_entry: EntryId,
    pub combined_scrollback_entries: Vec<EntryId>,
    pub chip_elements: Vec<ChipElement>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenSkillSelection {
    pub name: String,
    pub path: String,
    pub plugin_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChipElement {
    pub range: std::ops::Range<usize>,
    pub kind: ratatui_textarea::ElementKind,
    pub display: Option<ratatui::text::Line<'static>>,
}

impl AgentSession {
    pub(crate) fn new(
        id: AgentId,
        session_id: Option<event_model::SessionId>,
        models: ModelState,
        cwd: PathBuf,
        permission_mode: PermissionMode,
    ) -> Self {
        Self {
            id,
            session_id,
            models,
            state: AgentState::Idle,
            cwd,
            context_state: None,
            session_usage: None,
            goal_state: None,
            is_worktree: false,
            forked_from: None,
            subagent_sessions: HashMap::new(),
            pending_prompts: VecDeque::new(),
            staged_skill_selection: None,
            next_queue_id: 0,
            permission_mode,
            pending_permission_count: 0,
            question_pending: false,
            pending_extensions_fetch: false,
            mcp_init_progress: None,
            session_agent_name: None,
            controls: SessionControlState::default(),
            pending_mode_updates: Vec::new(),
            live_feedback: None,
            pending_authoritative_model_change: None,
            pending_authoritative_agent_change: None,
            agent_metadata_revision: 0,
            prompt_history: Vec::new(),
            prompt_history_loading: false,
            loading_replay: false,
            replay_first_applied: None,
            replay_first_frame: false,
            model_failure_reported: false,
            tracker: StreamUpdateTracker::new(),
            available_commands: Vec::new(),
            available_commands_generation: 0,
            available_tools: None,
            user_model_preference: None,
            deferred_model_switch: None,
            plan_mode_active: false,
            plan_completed: false,
            behavior_mode: tools::types::BehaviorId::Normal,
            plan_phase: None,
            deferred_session_mode: None,
            bg_tasks: BTreeMap::new(),
            bg_tool_call_to_task: HashMap::new(),
            scheduled_tasks: HashMap::new(),
            in_flight_prompt: None,
            compact_held_prompt: None,
            current_prompt_id: None,
            active_runtime_turn_id: None,
            turn_start_ms: None,
            turn_start_ms_prompt: None,
            turn_started_at: None,
            first_activity_logged_for: None,
            turn_paused_duration: Duration::ZERO,
            turn_paused_wall: Duration::ZERO,
            last_active_at: Some(Instant::now()),
            activity_started_at: None,
            last_activity: None,
            server_queue: ServerQueueProjection::default(),
            attached_as_viewer: false,
            self_originated_prompt_ids: VecDeque::new(),
            rewound_prompt_ids: VecDeque::new(),
            last_applied_event_seq: None,
            last_applied_grow_event_seq: None,
            last_seen_event_id: None,
            replay_live_cursor_seen: false,
            unexpected_replay_drops: 0,
            replayed_terminal_prompts: HashSet::new(),
            finalized_prompt: None,
            finalized_pr_meta: None,
            created_via_new: false,
        }
    }

    pub(crate) fn apply_scheduled_tasks_snapshot(
        &mut self,
        tasks: &[grow_runtime::ScheduledTask],
    ) {
        self.scheduled_tasks.clear();
        for task in tasks {
            let human_schedule = if task.recurring {
                format!("every {}s", task.interval_secs)
            } else {
                format!("in {}s", task.interval_secs)
            };
            self.scheduled_tasks.insert(
                task.id.clone(),
                ScheduledTaskInfo {
                    task_id: task.id.clone(),
                    prompt: task.prompt.clone(),
                    human_schedule,
                    created_at: Instant::now(),
                    next_fire_at: Some(task.next_fire_at().to_rfc3339()),
                    tag: if task.recurring {
                        "loop".to_owned()
                    } else {
                        "once".to_owned()
                    },
                    last_subagent_id: task.last_subagent_id.clone(),
                },
            );
        }
    }

    pub(crate) fn mark_forked_from(&mut self, parent_id: AgentId) {
        self.forked_from = Some(parent_id);
    }

    pub(crate) fn set_worktree(&mut self, is_worktree: bool) {
        self.is_worktree = is_worktree;
    }

    pub(crate) fn begin_replay(&mut self) {
        self.live_feedback = None;
        self.prompt_history_loading = true;
        self.loading_replay = true;
        self.replay_first_applied = None;
        self.replay_first_frame = false;
        self.replay_live_cursor_seen = false;
    }

    pub(crate) fn mark_created_via_new(&mut self) {
        self.created_via_new = true;
    }

    /// Every CreateSession starts history loading before the effect is sent.
    /// MCP progress is shared by all views, including unbound placeholders.
    pub(crate) fn can_create_session(&self) -> bool {
        self.session_id.is_none()
            && self.state.is_idle()
            && !self.prompt_history_loading
            && !self.loading_replay
    }

    pub(crate) fn begin_session_creation(&mut self) {
        self.prompt_history_loading = true;
        if self.mcp_init_progress.is_none() {
            self.update_mcp_init_progress(0, 0);
        }
    }

    pub(crate) fn agent_name(&self) -> Option<&str> {
        self.session_agent_name.as_deref()
    }

    pub(crate) fn begin_agent_metadata_read(&mut self) -> u64 {
        self.agent_metadata_revision = self.agent_metadata_revision.saturating_add(1);
        self.agent_metadata_revision
    }

    pub(crate) fn agent_metadata_read_is_current(&self, revision: u64) -> bool {
        self.agent_metadata_revision == revision
    }

    pub(crate) fn apply_agent_name(&mut self, name: Option<String>) -> bool {
        let changed = self.session_agent_name != name;
        self.session_agent_name = name;
        self.agent_metadata_revision = self.agent_metadata_revision.saturating_add(1);
        changed
    }

    pub(crate) fn enqueue_control(
        &mut self,
        control: PendingSessionControl,
    ) -> Option<(SessionControlToken, PendingSessionControl)> {
        Some(self.publish_control(control, false))
    }

    pub(crate) fn defer_control(&mut self, control: PendingSessionControl) {
        let _ = self.publish_control(control, true);
    }

    fn publish_control(
        &mut self,
        control: PendingSessionControl,
        needs_dispatch: bool,
    ) -> (SessionControlToken, PendingSessionControl) {
        let token = SessionControlToken {
            client_id: self.controls.client_id,
            generation: self.controls.generation,
            sequence: self.controls.next_sequence,
            dispatch_generation: self.controls.dispatch_generation,
        };
        self.controls.next_sequence = self.controls.next_sequence.saturating_add(1);
        let domain = control.domain();
        let queued = InFlightSessionControl {
            token,
            control,
            needs_dispatch,
        };
        let slot = self.controls.slot_mut(domain);
        slot.in_flight = Some(queued.clone());
        (token, queued.control)
    }

    pub(crate) fn screen_mode_control_handoff(&self) -> Option<SessionControlHandoff> {
        let session_id = self.session_id.as_ref()?.0.to_string();
        let sampling = self
            .controls
            .sampling
            .in_flight
            .as_ref()
            .and_then(|pending| {
                let PendingSessionControl::Model {
                    model_id,
                    effort,
                    effort_patch,
                } = &pending.control
                else {
                    return None;
                };
                Some(SamplingControlHandoff {
                    sequence: pending.token.sequence,
                    model_id: model_id.0.to_string(),
                    effort: *effort,
                    effort_patch: *effort_patch,
                })
            });
        let agent = self.controls.agent.in_flight.as_ref().and_then(|pending| {
            let PendingSessionControl::Agent { agent_name } = &pending.control else {
                return None;
            };
            Some(NamedControlHandoff {
                sequence: pending.token.sequence,
                name: agent_name.clone(),
            })
        });
        let behavior = self
            .controls
            .behavior
            .in_flight
            .as_ref()
            .and_then(|pending| {
                let PendingSessionControl::Behavior { mode } = pending.control else {
                    return None;
                };
                Some(BehaviorControlHandoff {
                    sequence: pending.token.sequence,
                    behavior: mode,
                })
            });
        if sampling.is_none() && agent.is_none() && behavior.is_none() {
            return None;
        }
        Some(SessionControlHandoff {
            session_id,
            client_id: self.controls.client_id,
            generation: self.controls.generation,
            sampling,
            agent,
            behavior,
        })
    }

    pub(crate) fn restore_screen_mode_control_handoff(&mut self, handoff: SessionControlHandoff) {
        self.controls.client_id = handoff.client_id;
        self.controls.generation = handoff.generation;
        let dispatch_generation = self.controls.dispatch_generation;
        let mut max_sequence = self.controls.next_sequence;

        let mut install =
            |domain: SessionControlDomain, sequence: u64, control: PendingSessionControl| {
                let token = SessionControlToken {
                    client_id: handoff.client_id,
                    generation: handoff.generation,
                    sequence,
                    dispatch_generation,
                };
                let slot = self.controls.slot_mut(domain);
                slot.in_flight = Some(InFlightSessionControl {
                    token,
                    control,
                    needs_dispatch: true,
                });
                slot.reconnect_applied_candidate = Some(token);
                max_sequence = max_sequence.max(sequence.saturating_add(1));
            };
        if let Some(sampling) = handoff.sampling {
            install(
                SessionControlDomain::Sampling,
                sampling.sequence,
                PendingSessionControl::Model {
                    model_id: ModelId::new(sampling.model_id),
                    effort: sampling.effort,
                    effort_patch: sampling.effort_patch,
                },
            );
        }
        if let Some(agent) = handoff.agent {
            install(
                SessionControlDomain::Agent,
                agent.sequence,
                PendingSessionControl::Agent {
                    agent_name: agent.name,
                },
            );
        }
        if let Some(behavior) = handoff.behavior {
            install(
                SessionControlDomain::Behavior,
                behavior.sequence,
                PendingSessionControl::Behavior {
                    mode: behavior.behavior,
                },
            );
        }
        self.controls.next_sequence = max_sequence;
    }

    pub(crate) fn complete_control(
        &mut self,
        token: SessionControlToken,
    ) -> SessionControlCompletion {
        let domain = [
            SessionControlDomain::Sampling,
            SessionControlDomain::Agent,
            SessionControlDomain::Behavior,
        ]
        .into_iter()
        .find(|domain| {
            self.controls
                .slot(*domain)
                .in_flight
                .as_ref()
                .is_some_and(|pending| pending.token == token)
        });
        let Some(domain) = domain else {
            return SessionControlCompletion::Stale;
        };
        let slot = self.controls.slot_mut(domain);
        if slot.reconnect_applied_candidate == Some(token) {
            slot.reconnect_applied_candidate = None;
        }
        slot.in_flight = None;
        SessionControlCompletion::Drained
    }

    pub(crate) fn claim_control_for_dispatch(
        &mut self,
    ) -> Option<(SessionControlToken, PendingSessionControl)> {
        let domain = [
            SessionControlDomain::Sampling,
            SessionControlDomain::Agent,
            SessionControlDomain::Behavior,
        ]
        .into_iter()
        .filter_map(|domain| {
            self.controls
                .slot(domain)
                .in_flight
                .as_ref()
                .filter(|pending| pending.needs_dispatch)
                .map(|pending| (domain, pending.token.sequence))
        })
        .min_by_key(|(_, sequence)| *sequence)
        .map(|(domain, _)| domain)?;
        let pending = self
            .controls
            .slot_mut(domain)
            .in_flight
            .as_mut()
            .expect("selected dispatchable control");
        pending.needs_dispatch = false;
        Some((pending.token, pending.control.clone()))
    }

    #[cfg(test)]
    pub(crate) fn invalidate_controls(&mut self) {
        self.controls.generation = self.controls.generation.saturating_add(1);
        self.controls.dispatch_generation = self.controls.dispatch_generation.saturating_add(1);
        self.controls.sampling = SessionControlSlot::default();
        self.controls.agent = SessionControlSlot::default();
        self.controls.behavior = SessionControlSlot::default();
        self.pending_authoritative_model_change = None;
        self.pending_authoritative_agent_change = None;
    }

    pub(crate) fn rearm_controls_for_reconnect(&mut self) {
        self.pending_mode_updates.clear();
        self.controls.dispatch_generation = self.controls.dispatch_generation.saturating_add(1);
        let controls = [
            SessionControlDomain::Sampling,
            SessionControlDomain::Agent,
            SessionControlDomain::Behavior,
        ]
        .into_iter()
        .filter_map(|domain| {
            let slot = self.controls.slot_mut(domain);
            let had_in_flight = slot.in_flight.is_some();
            let pending = slot.in_flight.take()?;
            slot.reconnect_applied_candidate = None;
            Some((domain, had_in_flight, pending))
        })
        .collect::<Vec<_>>();
        for (domain, had_in_flight, pending) in controls {
            let token = SessionControlToken {
                client_id: pending.token.client_id,
                generation: pending.token.generation,
                sequence: pending.token.sequence,
                dispatch_generation: self.controls.dispatch_generation,
            };
            let slot = self.controls.slot_mut(domain);
            if had_in_flight {
                slot.reconnect_applied_candidate = Some(token);
            }
            slot.in_flight = Some(InFlightSessionControl {
                token,
                control: pending.control,
                needs_dispatch: true,
            });
        }
        self.pending_authoritative_model_change = None;
        self.pending_authoritative_agent_change = None;
    }

    pub(crate) fn has_pending_model_control(
        &self,
        model_id: &ModelId,
        effort: Option<ReasoningEffort>,
    ) -> bool {
        let slot = &self.controls.sampling;
        slot.in_flight.iter().any(|pending| {
            matches!(
                &pending.control,
                PendingSessionControl::Model {
                    model_id: pending_model,
                    effort: pending_effort,
                    ..
                } if pending_model == model_id && *pending_effort == effort
            )
        })
    }

    pub(crate) fn has_pending_behavior_control(&self, mode: tools::types::BehaviorId) -> bool {
        let slot = &self.controls.behavior;
        slot.in_flight.iter().any(|pending| {
            matches!(
                &pending.control,
                PendingSessionControl::Behavior { mode: pending_mode }
                    if *pending_mode == mode
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn defer_authoritative_agent_change(&mut self, agent_name: String) {
        self.pending_authoritative_agent_change = Some(agent_name);
    }

    pub(crate) fn take_deferred_authoritative_controls(
        &mut self,
    ) -> (Option<(String, Option<String>)>, Option<String>) {
        (
            (!self.sampling_control_pending())
                .then(|| self.pending_authoritative_model_change.take())
                .flatten(),
            (!self.agent_control_pending())
                .then(|| self.pending_authoritative_agent_change.take())
                .flatten(),
        )
    }

    pub(crate) fn controls_pending(&self) -> bool {
        self.controls
            .slots()
            .into_iter()
            .any(|slot| slot.in_flight.is_some())
    }

    pub(crate) fn sampling_control_pending(&self) -> bool {
        self.controls.sampling.in_flight.is_some()
    }

    pub(crate) fn resolve_sampling_control(
        &mut self,
        model_id: &ModelId,
        effort: Option<ReasoningEffort>,
    ) -> bool {
        let Some((token, matches)) = self.controls.sampling.in_flight.as_ref().map(|pending| {
            let matches = match &pending.control {
                PendingSessionControl::Model {
                    model_id: desired_model,
                    effort: desired_effort,
                    effort_patch,
                } => {
                    let expected_effort = (*desired_effort).or_else(|| {
                        self.models
                            .available
                            .get(desired_model)
                            .and_then(|info| parse_reasoning_effort_meta(info.meta.as_ref()))
                    });
                    desired_model == model_id
                        && (*desired_effort == effort
                            || (!*effort_patch && expected_effort == effort))
                }
                PendingSessionControl::Agent { .. } | PendingSessionControl::Behavior { .. } => {
                    false
                }
            };
            (pending.token, matches)
        }) else {
            return false;
        };
        matches && self.complete_control(token) == SessionControlCompletion::Drained
    }

    pub(crate) fn resolve_agent_control(&mut self, agent_name: &str) -> bool {
        let Some((token, matches)) = self.controls.agent.in_flight.as_ref().map(|pending| {
            let matches = matches!(
                &pending.control,
                PendingSessionControl::Agent { agent_name: desired } if desired == agent_name
            );
            (pending.token, matches)
        }) else {
            return false;
        };
        matches && self.complete_control(token) == SessionControlCompletion::Drained
    }

    pub(crate) fn reset_behavior_binding(&mut self) {
        self.pending_mode_updates.clear();
        self.behavior_mode = tools::types::BehaviorId::Normal;
        self.plan_mode_active = false;
        self.plan_phase = None;
        self.plan_completed = false;
        self.goal_state = None;
        self.tracker.clear_behavior_availability();
    }

    pub(crate) fn apply_behavior_direct(&mut self, behavior: tools::types::BehaviorId) {
        self.behavior_mode = behavior;
        self.plan_mode_active = behavior.is_plan();
        if !behavior.is_plan() {
            self.plan_phase = None;
        }
    }

    pub(crate) fn sampling_control_target(&self) -> Option<(ModelId, Option<ReasoningEffort>)> {
        let pending = self.controls.sampling.in_flight.as_ref();
        pending
            .and_then(|pending| match &pending.control {
                PendingSessionControl::Model {
                    model_id, effort, ..
                } => Some((model_id.clone(), *effort)),
                PendingSessionControl::Agent { .. } | PendingSessionControl::Behavior { .. } => {
                    None
                }
            })
            .or_else(|| self.deferred_model_switch.clone())
    }

    pub(crate) fn models_for_control_intent(&self) -> ModelState {
        let mut models = self.models.clone();
        if let Some((model_id, effort)) = self.sampling_control_target() {
            models.set_current(model_id, effort);
        }
        models
    }

    /// Model state for ordinary UI projection: bound sessions project only the
    /// authoritative committed model until `ModelChanged` arrives, while
    /// pre-session placeholders (`session_id.is_none()`) immediately reflect
    /// any local `deferred_model_switch` in the footer, context bar, and hints.
    pub(crate) fn models_for_display(&self) -> std::borrow::Cow<'_, ModelState> {
        if self.session_id.is_none() && self.deferred_model_switch.is_some() {
            std::borrow::Cow::Owned(self.models_for_control_intent())
        } else {
            std::borrow::Cow::Borrowed(&self.models)
        }
    }

    fn pending_sampling_transition(
        &self,
        show_provider: bool,
    ) -> Option<(bool, String, Option<ReasoningEffort>, String)> {
        self.session_id.as_ref()?;
        let PendingSessionControl::Model {
            model_id,
            effort,
            effort_patch,
        } = &self.controls.sampling.in_flight.as_ref()?.control
        else {
            return None;
        };
        let target_effort = (*effort).or_else(|| {
            (!*effort_patch)
                .then(|| {
                    self.models
                        .available
                        .get(model_id)
                        .and_then(|info| parse_reasoning_effort_meta(info.meta.as_ref()))
                })
                .flatten()
        });
        let same_model = self.models.current.as_ref() == Some(model_id);
        if same_model && self.models.reasoning_effort == target_effort {
            return None;
        }
        let target_name = if show_provider {
            model_id.0.to_string()
        } else {
            self.models
                .available
                .get(model_id)
                .map(|info| info.name.clone())
                .unwrap_or_else(|| model_id.0.to_string())
        };
        let target_label = match target_effort {
            Some(eff) => format!("{target_name} ({eff})"),
            None => target_name.clone(),
        };
        Some((same_model, target_name, target_effort, target_label))
    }

    /// Prompt footer model label shared by Full TUI and Minimal TUI.
    ///
    /// Preserves the authoritative committed model while a mid-turn sampling
    /// switch is pending, appending `→ <target>` (or `(<from> → <to>)` for an
    /// effort-only switch) until `RuntimeEvent::ModelChanged` resolves it.
    pub(crate) fn prompt_model_label(&self, show_provider: bool) -> Option<String> {
        let committed = self.models_for_display().prompt_label(show_provider);
        let Some((same_model, target_name, target_effort, target_label)) =
            self.pending_sampling_transition(show_provider)
        else {
            return committed;
        };
        if same_model {
            let from = self
                .models
                .reasoning_effort
                .map(|e| e.to_string())
                .unwrap_or_else(|| "default".to_string());
            let to = target_effort
                .map(|e| e.to_string())
                .unwrap_or_else(|| "default".to_string());
            return Some(format!("{target_name} ({from} → {to})"));
        }
        match committed {
            Some(cur) => Some(format!("{cur} → {target_label}")),
            None => Some(format!("→ {target_label}")),
        }
    }

    /// Compact summary of pending session controls for the turn-status line.
    pub(crate) fn pending_control_status(&self) -> Option<String> {
        self.session_id.as_ref()?;
        let running = self.state.is_turn_running();
        let mut parts: Vec<String> = Vec::new();
        if let Some((_, _, _, target_label)) =
            self.pending_sampling_transition(crate::appearance::cache::load_show_model_provider())
        {
            if running {
                parts.push(format!("model → {target_label} (next step)"));
            } else {
                parts.push(format!("model → {target_label}"));
            }
        }
        if let Some(PendingSessionControl::Agent { agent_name }) = self
            .controls
            .agent
            .in_flight
            .as_ref()
            .map(|pending| &pending.control)
            && self.agent_name() != Some(agent_name.as_str())
        {
            if running {
                parts.push(format!("agent → {agent_name} (next turn)"));
            } else {
                parts.push(format!("agent → {agent_name}"));
            }
        }
        if let Some(mode) = self.behavior_control_target()
            && mode != self.behavior_mode
        {
            let label = mode.display_label().to_ascii_lowercase();
            if running {
                parts.push(format!("mode → {label} (next turn)"));
            } else {
                parts.push(format!("mode → {label}"));
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub(crate) fn agent_control_pending(&self) -> bool {
        self.controls.agent.in_flight.is_some()
    }

    pub(crate) fn control_feedback_active(&self) -> bool {
        self.live_feedback.is_some() || self.pending_control_status().is_some()
    }

    pub(crate) fn set_live_feedback(
        &mut self,
        key: impl Into<String>,
        tone: crate::scrollback::blocks::NoticeTone,
        message: impl Into<String>,
    ) {
        self.live_feedback = Some((
            key.into(),
            crate::scrollback::blocks::UiFeedback::new(tone, message),
        ));
    }

    pub(crate) fn clear_live_feedback(&mut self, key: &str) {
        if self
            .live_feedback
            .as_ref()
            .is_some_and(|(active, _)| *active == key)
        {
            self.live_feedback = None;
        }
    }

    pub(crate) fn live_status(&self, width: usize) -> Option<String> {
        let owned;
        let progress = if let Some((_, feedback)) = self.live_feedback.as_ref() {
            feedback.as_str()
        } else {
            owned = self.pending_control_status()?;
            owned.as_str()
        };
        if UnicodeWidthStr::width(progress) <= width {
            Some(progress.to_owned())
        } else {
            Some(crate::render::line_utils::truncate_str(progress, width))
        }
    }

    pub(crate) fn agent_switch_in_flight(&self) -> bool {
        self.controls
            .agent
            .in_flight
            .as_ref()
            .is_some_and(|pending| matches!(pending.control, PendingSessionControl::Agent { .. }))
    }

    pub(crate) fn behavior_control_target(&self) -> Option<tools::types::BehaviorId> {
        let slot = &self.controls.behavior;
        slot.in_flight
            .iter()
            .find_map(|pending| match &pending.control {
                PendingSessionControl::Behavior { mode } => Some(*mode),
                PendingSessionControl::Model { .. } | PendingSessionControl::Agent { .. } => None,
            })
    }

    pub(crate) fn effective_behavior(&self) -> tools::types::BehaviorId {
        self.behavior_control_target()
            .or(self.deferred_session_mode)
            .unwrap_or(self.behavior_mode)
    }

    pub(crate) fn effective_plan_mode(&self) -> bool {
        self.effective_behavior().is_plan()
    }

    pub(crate) fn resolve_in_flight_behavior(
        &mut self,
        observed: tools::types::BehaviorId,
        resolution: BehaviorControlResolution,
        _outcome_target: Option<tools::types::BehaviorId>,
    ) -> Option<SessionControlCompletion> {
        let (token, target) = match self.controls.behavior.in_flight.as_ref()? {
            InFlightSessionControl {
                token,
                control: PendingSessionControl::Behavior { mode },
                ..
            } => (*token, *mode),
            _ => return None,
        };
        let settled = match resolution {
            BehaviorControlResolution::Applied => target == observed,
        };
        settled.then(|| self.complete_control(token))
    }

    #[cfg(test)]
    pub(crate) fn model_switch_pending(&self) -> bool {
        self.sampling_control_pending()
    }

    #[cfg(test)]
    pub(crate) fn agent_switch_target(&self) -> Option<&str> {
        let slot = &self.controls.agent;
        slot.in_flight
            .iter()
            .find_map(|pending| match &pending.control {
                PendingSessionControl::Agent { agent_name } => Some(agent_name.as_str()),
                PendingSessionControl::Model { .. } | PendingSessionControl::Behavior { .. } => {
                    None
                }
            })
    }

    #[cfg(test)]
    pub(crate) fn begin_model_switch_for_test(&mut self) -> SessionControlToken {
        let _ = self.enqueue_control(PendingSessionControl::Model {
            model_id: ModelId::new("test-model-control"),
            effort: None,
            effort_patch: false,
        });
        self.controls
            .sampling
            .in_flight
            .as_ref()
            .expect("test model control was admitted")
            .token
    }

    #[cfg(test)]
    pub(crate) fn begin_agent_switch(&mut self, name: impl Into<String>) -> SessionControlToken {
        let _ = self.enqueue_control(PendingSessionControl::Agent {
            agent_name: name.into(),
        });
        self.controls
            .agent
            .in_flight
            .as_ref()
            .expect("test Agent control was admitted")
            .token
    }

    #[cfg(test)]
    pub(crate) fn begin_behavior_switch(
        &mut self,
        mode: tools::types::BehaviorId,
    ) -> SessionControlToken {
        let _ = self.enqueue_control(PendingSessionControl::Behavior { mode });
        self.controls
            .behavior
            .in_flight
            .as_ref()
            .expect("test Behavior control was admitted")
            .token
    }

    #[cfg(test)]
    pub(crate) fn complete_agent_switch(&mut self) -> bool {
        let Some(token) = self.controls.agent.in_flight.as_ref().and_then(|pending| {
            matches!(pending.control, PendingSessionControl::Agent { .. }).then_some(pending.token)
        }) else {
            return false;
        };
        self.complete_control(token) != SessionControlCompletion::Stale
    }

    #[cfg(test)]
    pub(crate) fn current_control_token_for_test(&self) -> SessionControlToken {
        self.controls
            .slots()
            .into_iter()
            .filter_map(|slot| slot.in_flight.as_ref())
            .min_by_key(|pending| pending.token.sequence)
            .expect("test requires an in-flight session control")
            .token
    }

    pub(crate) fn apply_full_context_info(&mut self, next: ContextInfo) {
        self.context_state = Some(next);
    }

    pub(crate) fn apply_context_used(&mut self, used: u64, total: u64) {
        let total = if total > 0 {
            total
        } else {
            self.context_state.as_ref().map(|s| s.total).unwrap_or(0)
        };
        match self.context_state.as_mut() {
            Some(snap) => {
                snap.used = used;
                if total > 0 {
                    snap.total = total;
                }
                snap.usage_pct = usage_percentage_u8(used, snap.total);
                snap.free_tokens = free_tokens(snap.total, used);
            }
            None => {
                self.context_state = Some(ContextInfo::from_notification(used, total));
            }
        }
    }

    pub fn permission_mode(&self) -> PermissionMode {
        self.permission_mode
    }

    pub fn is_always_approve(&self) -> bool {
        matches!(self.permission_mode, PermissionMode::AlwaysApprove)
    }

    pub fn is_auto(&self) -> bool {
        matches!(self.permission_mode, PermissionMode::Auto)
    }

    pub(crate) fn needs_input(&self) -> bool {
        self.pending_permission_count > 0 || self.question_pending
    }

    pub(crate) fn mcp_init_progress(&self) -> Option<&McpInitProgress> {
        self.mcp_init_progress.as_ref()
    }

    pub(crate) fn update_mcp_init_progress(&mut self, total: u32, connected: u32) {
        match self.mcp_init_progress.as_mut() {
            Some(progress) => {
                progress.total = total;
                progress.connected = connected;
            }
            None => {
                self.mcp_init_progress = Some(McpInitProgress {
                    total,
                    connected,
                    started_at: Instant::now(),
                });
            }
        }
    }

    pub(crate) fn clear_mcp_init_progress(&mut self) -> bool {
        self.mcp_init_progress.take().is_some()
    }

    pub(crate) fn set_pending_extensions_fetch(&mut self) {
        self.pending_extensions_fetch = true;
    }

    pub(crate) fn take_pending_extensions_fetch(&mut self) -> bool {
        std::mem::take(&mut self.pending_extensions_fetch)
    }

    pub(crate) fn clear_pending_extensions_fetch(&mut self) {
        self.pending_extensions_fetch = false;
    }

    #[cfg(test)]
    pub(crate) fn pending_extensions_fetch(&self) -> bool {
        self.pending_extensions_fetch
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_permission_mode_for_test(&mut self, mode: PermissionMode) {
        self.permission_mode = mode;
    }

    pub fn handle_update(
        &mut self,
        update: event_model::SessionUpdate,
        meta: &NotificationMeta,
        scrollback: &mut ScrollbackState,
    ) -> bool {
        self.tracker.set_session_cwd(&self.cwd);
        self.tracker.handle_update(update, meta, scrollback)
    }

    pub fn start_turn(&mut self, scrollback: &mut ScrollbackState) {
        self.model_failure_reported = false;
        self.tracker.finish_turn(scrollback);
        self.compact_held_prompt = None;
        self.active_runtime_turn_id = None;
        self.tracker.set_session_cwd(&self.cwd);
        self.state = AgentState::TurnRunning;
        self.in_flight_prompt = None;
    }

    pub fn finish_turn(&mut self, scrollback: &mut ScrollbackState) {
        self.tracker.finish_turn(scrollback);
        self.clear_live_feedback("compaction");
        self.state = AgentState::Idle;
        self.model_failure_reported = false;
        self.in_flight_prompt = None;
        self.compact_held_prompt = None;
        self.current_prompt_id = None;
        self.active_runtime_turn_id = None;
    }

    pub fn has_running_bg_tasks(&self) -> bool {
        self.bg_tasks
            .values()
            .any(|t| t.status == BgTaskStatus::Running)
    }

    pub(crate) fn is_withdrawing_prompt(&self) -> bool {
        self.state.is_cancelling()
            && self
                .in_flight_prompt
                .as_ref()
                .is_some_and(|p| p.prompt_id.is_some() && p.prompt_id == self.current_prompt_id)
    }

    pub fn cancel_turn(&mut self, _scrollback: &mut ScrollbackState) {
        if self.state.is_turn_running() {
            self.state = AgentState::TurnCancelling;
        }
    }

    pub fn turn_activity(&self) -> Option<TurnActivity> {
        if matches!(self.state, AgentState::TurnRunning) {
            self.tracker.activity()
        } else {
            None
        }
    }

    pub fn set_compaction_activity(&mut self, activity: Option<TurnActivity>) {
        self.tracker.set_compaction_activity(activity);
    }

    pub fn record_compaction_block(
        &mut self,
        block: crate::scrollback::RenderBlock,
        scrollback: &mut ScrollbackState,
    ) {
        self.tracker.record_compaction_block(block, scrollback);
    }

    pub fn set_retry_activity(&mut self, activity: Option<TurnActivity>) {
        self.tracker.set_retry_activity(activity);
    }

    pub fn handle_sampling_attempt(
        &mut self,
        request_id: String,
        attempt: u32,
        state: crate::stream::tracker::SamplingAttemptState,
        scrollback: &mut ScrollbackState,
    ) -> bool {
        self.tracker
            .handle_sampling_attempt(request_id, attempt, state, scrollback)
    }

    pub(crate) fn discard_active_streaming_draft(
        &mut self,
        scrollback: &mut ScrollbackState,
    ) -> bool {
        self.tracker.discard_active_streaming_draft(scrollback)
    }

    pub fn start_command(&mut self, command: AgentCommand) {
        self.state = AgentState::CommandRunning {
            command,
            started_at: Instant::now(),
        };
    }

    pub fn finish_command(&mut self) {
        self.state = AgentState::Idle;
    }

    pub fn cancel_compact_command(&mut self) {
        if let AgentState::CommandRunning {
            command: AgentCommand::Compact,
            ..
        } = &self.state
        {
            self.state = AgentState::CommandCancelling {
                command: AgentCommand::Compact,
            };
        }
    }

    pub fn enqueue_prompt(&mut self, text: String) -> u64 {
        self.enqueue_entry(text, QueueEntryKind::Prompt)
    }

    pub fn enqueue_prompt_with_skill_tokens(
        &mut self,
        text: String,
        skill_token_ranges: Vec<std::ops::Range<usize>>,
    ) -> u64 {
        self.enqueue_entry_at(text, QueueEntryKind::Prompt, false, skill_token_ranges)
    }

    pub fn enqueue_prompt_front(&mut self, text: String) -> u64 {
        self.enqueue_entry_at(text, QueueEntryKind::Prompt, true, Vec::new())
    }

    pub fn enqueue_in_flight_prompt_front(&mut self, prompt: InFlightPrompt) -> u64 {
        let id = self.next_queue_id;
        self.next_queue_id += 1;
        self.pending_prompts.push_front(QueuedPrompt {
            prompt_id: prompt.prompt_id,
            expected_turn_id: prompt.expected_turn_id,
            images: prompt.images,
            chip_elements: prompt.chip_elements,
            ..QueuedPrompt::plain(id, prompt.text, QueueEntryKind::Prompt)
        });
        id
    }

    pub fn enqueue_command(&mut self, text: String) -> u64 {
        self.enqueue_entry(text, QueueEntryKind::Command)
    }

    pub fn enqueue_bash_command(&mut self, text: String) -> u64 {
        self.enqueue_entry(text, QueueEntryKind::BashCommand)
    }

    pub fn enqueue_entry(&mut self, text: String, kind: QueueEntryKind) -> u64 {
        self.enqueue_entry_at(text, kind, false, Vec::new())
    }

    fn enqueue_entry_at(
        &mut self,
        text: String,
        kind: QueueEntryKind,
        front: bool,
        skill_token_ranges: Vec<std::ops::Range<usize>>,
    ) -> u64 {
        let id = self.next_queue_id;
        self.next_queue_id += 1;
        let entry = QueuedPrompt {
            skill_token_ranges,
            ..QueuedPrompt::plain(id, text, kind)
        };
        if front {
            self.pending_prompts.push_front(entry);
        } else {
            self.pending_prompts.push_back(entry);
        }
        id
    }

    pub fn dequeue_prompt(&mut self) -> Option<QueuedPrompt> {
        self.pending_prompts.pop_front()
    }

    pub fn dequeue_combined_prompt(&mut self, editing_id: Option<u64>) -> Option<QueuedPrompt> {
        if self.pending_prompts.is_empty() {
            return None;
        }
        let can_combine = |p: &QueuedPrompt| -> bool {
            editing_id != Some(p.id)
                && p.kind == QueueEntryKind::Prompt
                && !p.requires_review
                && p.prompt_id.is_none()
                && p.wire_matches_display()
                && !p.text.trim().is_empty()
        };
        let Some(front) = self.pending_prompts.front() else {
            return None;
        };
        if !can_combine(front) {
            return self.pending_prompts.pop_front();
        }
        let mut n = 1usize;
        for item in self.pending_prompts.iter().skip(1) {
            if can_combine(item) && item.images.is_empty() {
                n += 1;
            } else {
                break;
            }
        }
        let mut merged = self.pending_prompts.pop_front()?;
        if n == 1 {
            return Some(merged);
        }
        let mut segments = vec![merged.text.clone()];
        for _ in 1..n {
            let next = self
                .pending_prompts
                .pop_front()
                .expect("prefix length checked");
            let shift = segments.join(QUEUE_TEXT_SEPARATOR).len() + QUEUE_TEXT_SEPARATOR.len();
            segments.push(next.text.clone());
            merged
                .chip_elements
                .extend(next.chip_elements.into_iter().map(|c| ChipElement {
                    range: (c.range.start + shift)..(c.range.end + shift),
                    kind: c.kind,
                    display: c.display,
                }));
            merged.wire_blocks = None;
            merged.display_as_skill = false;
        }
        merged.text = segments.join(QUEUE_TEXT_SEPARATOR);
        merged.skill_token_ranges.clear();
        merged.combined_texts = segments;
        Some(merged)
    }

    pub fn queue_len(&self) -> usize {
        self.pending_prompts.len()
    }

    pub fn queue_position(&self, id: u64) -> Option<usize> {
        self.pending_prompts.iter().position(|p| p.id == id)
    }

    pub fn swap_prompt_up(&mut self, id: u64) {
        if let Some(pos) = self.queue_position(id)
            && pos > 0
        {
            self.pending_prompts.swap(pos, pos - 1);
        }
    }

    pub fn swap_prompt_down(&mut self, id: u64) {
        if let Some(pos) = self.queue_position(id)
            && pos + 1 < self.pending_prompts.len()
        {
            self.pending_prompts.swap(pos, pos + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_session() -> AgentSession {
        AgentSession::new(
            AgentId(0),
            None,
            ModelState::default(),
            PathBuf::from("/tmp"),
            PermissionMode::Ask,
        )
    }

    #[test]
    fn enqueue_assigns_monotonic_ids() {
        let mut s = test_session();
        let id0 = s.enqueue_prompt("first".into());
        let id1 = s.enqueue_prompt("second".into());
        let id2 = s.enqueue_prompt("third".into());
        assert_eq!(id0, 0);
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
        assert_eq!(s.queue_len(), 3);
    }

    #[test]
    fn dequeue_combined_merges_plain_prompts() {
        let mut s = test_session();
        s.enqueue_prompt("one".into());
        s.enqueue_prompt("two".into());
        let merged = s.dequeue_combined_prompt(None).unwrap();
        assert_eq!(merged.text, "one\n\ntwo");
        assert_eq!(merged.combined_texts, vec!["one", "two"]);
        assert!(s.dequeue_prompt().is_none());
    }

    #[test]
    fn goal_display_state_projects_runtime_usage_and_timestamps() {
        let mut goal = grow_runtime::GoalState::new("Ship live stats", Some(500_000));
        goal.created_at = "2026-12-02T15:00:00+00:00".to_owned();
        goal.updated_at = "2026-12-02T15:05:30+00:00".to_owned();
        goal.status = grow_runtime::GoalStatus::Paused;
        goal.usage = grow_runtime::GoalUsageTotals {
            input_cache_hit_tokens: 120_000,
            input_cache_miss_tokens: 30_000,
            input_unclassified_tokens: 5_000,
            output_tokens: 2_500,
            total_tokens: 157_500,
        };

        let display = GoalDisplayState::from_runtime_goal(&goal, 0);
        assert_eq!(display.tokens_used, 157_500);
        assert_eq!(display.usage_breakdown.cached_input_tokens, 120_000);
        assert_eq!(display.usage_breakdown.uncached_input_tokens, 30_000);
        assert_eq!(display.usage_breakdown.unclassified_input_tokens, 5_000);
        assert_eq!(display.usage_breakdown.output_tokens, 2_500);
        assert_eq!(display.created_at, "2026-12-02T15:00:00+00:00");
        assert_eq!(display.updated_at, "2026-12-02T15:05:30+00:00");
        assert_eq!(display.elapsed_ms, 330_000);
    }
}
