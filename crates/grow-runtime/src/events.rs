//! Strongly-typed in-process event, snapshot, and HITL interaction contracts
//! emitted by `grow-runtime` to `pager`, `pager-minimal`, and `grow -p` headless.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tool_types::{BehaviorAvailability, BehaviorId, ReasoningEffort};
use tools::implementations::grow_build::scheduler::types::ScheduledTask;
use tools::implementations::grow_build::todo::TodoItem;
use tools::implementations::skills::types::SkillInfo;

use crate::config::PermissionMode;
use crate::goal::GoalState;
use crate::live_config::{ConfigDomain, TriStateOverride};
use crate::queue::DraftQueueItem;
use crate::types::{
    ContextInfo, HooksListResponse, McpServersListResponse, PromptUsage, SessionModelState,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallLifecycle {
    Queued,
    AwaitingApproval,
    Running,
    Backgrounded,
    Completed,
    Failed,
    Cancelled,
}

/// The native search_tools evidence is also the JSON receipt stored in history.
/// A page is independent of the names selected for subsequent requests.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSearchReceipt {
    pub tools: Vec<DiscoveredTool>,
    pub admitted: Vec<String>,
    pub total_matched: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DiscoveredTool {
    pub name: String,
    pub group: String,
    pub description: String,
}

/// Skill search already renders the original receipt in the system action's details.
pub fn skill_search_counts(receipt: &serde_json::Value) -> Option<(usize, usize)> {
    let returned = receipt.get("matches")?.as_array()?.len();
    let total = usize::try_from(receipt.get("totalMatched")?.as_u64()?).ok()?;
    Some((returned, total))
}

/// Async ReAct cross-step scheduling metadata projected from Solaris v0.12.0
/// `WatchEvent(type: "tool").schedule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallSchedule {
    pub batch_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack: Option<String>,
    #[serde(default)]
    pub delivered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafePointEntry {
    pub point_id: String,
    pub turn_index: u64,
    pub created_at: String,
    pub preview: String,
}

/// A prompt and its preceding safe point, pinned to the branch shown in the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindPointInfo {
    pub prompt_index: usize,
    pub message_index: u64,
    pub point_id: String,
    pub branch_id: String,
    pub head: String,
    pub created_at: String,
    pub prompt_preview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    pub result_text: Option<String>,
    pub is_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptMessage {
    pub index: u64,
    pub role: String,
    pub text: String,
    pub reasoning: Option<String>,
    pub images_count: usize,
    pub tool_calls: Vec<TranscriptToolCall>,
    pub synthetic: bool,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTaskEntry {
    pub task_id: String,
    pub command: String,
    pub description: Option<String>,
    pub is_monitor: bool,
    pub output_file: PathBuf,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentEntry {
    pub conversation_id: String,
    pub parent_id: Option<String>,
    pub profile_id: String,
    pub lifecycle: String,
    pub phase: Option<String>,
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_headline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_board_rev: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<TodoItem>,
}

pub const DEFAULT_HISTORY_PAGE_LIMIT: usize = 60;
pub const DEFAULT_HISTORY_PAGE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Lightweight history metadata carried inside [`SessionRuntimeSnapshot`] so clients know the
/// transcript dimensions immediately without cloning or projecting full message payloads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryMeta {
    /// Total non-tool transcript messages in `"main"`.
    pub total_messages: usize,
    /// Total non-synthetic user turns in `"main"`.
    pub total_turns: usize,
    /// Highest Solaris message index in `"main"`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_index: Option<u64>,
}

/// Unified paginated history query consumed by `RuntimeController::read_messages_page`.
/// Aligned with the planned Solaris v0.10.0 native `Session::messages_page` contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoryPageQuery {
    /// Most recent `limit` transcript messages.
    Latest { limit: usize },
    /// Up to `limit` transcript messages strictly before `before_index`.
    Before { before_index: u64, limit: usize },
    /// Up to `limit` transcript messages strictly after `after_index`.
    After { after_index: u64, limit: usize },
    /// Centered window around `target_index` (`before` older + target + `after` newer).
    Around {
        target_index: u64,
        before: usize,
        after: usize,
    },
}

/// Paginated transcript slice returned by `RuntimeController::read_messages_page`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    pub session_id: String,
    pub conversation_id: String,
    pub messages: Vec<TranscriptMessage>,
    pub total_messages: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_index: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_index: Option<u64>,
    pub has_older: bool,
    pub has_newer: bool,
}

/// Lightweight turn catalog entry for the timeline rail and jump-to-turn navigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineCatalogEntry {
    /// 0-based user turn ordinal across the full conversation.
    pub ordinal: u64,
    /// Solaris message index for direct `HistoryPageQuery::Around` jumps.
    pub message_index: u64,
    /// Bounded single-line preview for rail hover tooltips.
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRuntimeSnapshot {
    pub session_id: String,
    pub title: String,
    #[serde(default)]
    pub manual_title: bool,
    pub cwd: PathBuf,
    pub worktree_path: Option<PathBuf>,
    pub model_state: SessionModelState,
    pub permission_mode: PermissionMode,
    pub behavior: BehaviorId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behavior_availability: Option<BehaviorAvailability>,
    pub agent_name: String,
    pub context: ContextInfo,
    pub usage: PromptUsage,
    pub history: HistoryMeta,
    pub safe_points: Vec<SafePointEntry>,
    pub goal: Option<GoalState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_board_rev: Option<u64>,
    pub todos: Vec<TodoItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_headline: Option<String>,
    pub draft_queue: Vec<DraftQueueItem>,
    pub scheduled_tasks: Vec<ScheduledTask>,
    pub background_tasks: Vec<MonitorTaskEntry>,
    pub subagents: Vec<SubagentEntry>,
    #[serde(default)]
    pub available_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InteractionPrompt {
    ToolApproval {
        interaction_id: String,
        conversation_id: String,
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
        reason: String,
        diff_preview: Option<String>,
        expires_at: Option<String>,
        #[serde(default)]
        non_bypassable: bool,
    },
    AskUser {
        interaction_id: String,
        conversation_id: String,
        prompt: String,
        questions: serde_json::Value,
        expires_at: Option<String>,
    },
    PlanApproval {
        interaction_id: String,
        conversation_id: String,
        /// Solaris `callRef` of the `plan_control` tool call awaiting approval.
        tool_call_id: String,
        plan_markdown: String,
        is_amendment: bool,
        /// Authoritative retained-plan identity for this approval prompt.
        submission_id: u64,
        artifact_revision: u64,
        artifact_hash: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanApprovalOutcome {
    Approved,
    Cancelled,
    Abandoned,
    Deferred,
}

/// Durable accepted Plan decision identity. Action strings match Pager's receipt
/// contract: `approve`, `revise`, `abandon`, `defer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PlanDecisionReceipt {
    pub submission_id: u64,
    pub decision_id: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
}

impl PlanApprovalOutcome {
    pub fn action(self) -> &'static str {
        match self {
            Self::Approved => "approve",
            Self::Cancelled => "revise",
            Self::Abandoned => "abandon",
            Self::Deferred => "defer",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InteractionResolution {
    ToolApproval {
        approved: bool,
        remember_rule: Option<String>,
        switch_mode: Option<PermissionMode>,
        feedback: Option<String>,
    },
    AskUser {
        answer: serde_json::Value,
    },
    PlanApproval {
        outcome: PlanApprovalOutcome,
        feedback: Option<String>,
        /// Pager decision identity; omitted only by non-interactive internal callers.
        submission_id: Option<u64>,
        decision_id: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub enum RuntimeEvent {
    Snapshot(Box<SessionRuntimeSnapshot>),
    TextDelta {
        conversation_id: String,
        turn_id: String,
        request_ref: Option<String>,
        attempt: Option<u32>,
        delta: String,
    },
    ReasoningDelta {
        conversation_id: String,
        turn_id: String,
        request_ref: Option<String>,
        attempt: Option<u32>,
        delta: String,
    },
    /// Solaris `attempt_retry` watch event emitted after a retryable model attempt fails
    /// and before backoff sleep begins for the next attempt.
    AttemptRetry {
        conversation_id: String,
        turn_id: Option<String>,
        request_ref: String,
        purpose: String,
        model: String,
        failed_attempt: u32,
        next_attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        code: String,
        had_delta: bool,
        detail: Option<String>,
    },
    TurnStarted {
        conversation_id: String,
        turn_id: String,
    },
    TurnCompleted {
        conversation_id: String,
        turn_id: String,
        usage: PromptUsage,
        structured_output: Option<serde_json::Value>,
    },
    TurnFailed {
        conversation_id: String,
        turn_id: String,
        code: String,
        message: String,
    },
    TurnCancelled {
        conversation_id: String,
        turn_id: String,
    },
    ConversationPhaseChanged {
        conversation_id: String,
        lifecycle: String,
        phase: String,
    },
    /// Authoritative metadata snapshot for a child conversation (emitted on first observation
    /// and child turn/state boundaries so observers immediately see role, title, model, and
    /// delegated initial prompt).
    SubagentUpdated(SubagentEntry),
    /// A user prompt or mid-turn steer interjection was durably admitted by the runtime outside
    /// an optimistic foreground `SendPrompt` push (e.g. mid-turn `steer`, queue `Send now`,
    /// direct child steer, or idle draft-queue drain) and should appear in scrollback.
    UserPromptAccepted {
        conversation_id: String,
        message_id: Option<String>,
        text: String,
        is_interjection: bool,
    },
    ToolCallState {
        conversation_id: String,
        turn_id: String,
        call_id: String,
        call_ref: String,
        tool_name: String,
        status: ToolCallLifecycle,
        raw_input: Option<serde_json::Value>,
        raw_output: Option<serde_json::Value>,
        output_text: Option<String>,
        diff_preview: Option<String>,
        schedule: Option<ToolCallSchedule>,
        is_error: bool,
    },
    ToolProgress {
        conversation_id: String,
        turn_id: String,
        call_id: String,
        tool_name: String,
        message: String,
    },
    InteractionRequested(InteractionPrompt),
    InteractionSettled {
        interaction_id: String,
        status: String,
    },
    /// Emitted after a Plan decision was durably accepted by the runtime.
    PlanDecisionAccepted {
        session_id: String,
        receipt: PlanDecisionReceipt,
    },
    CompactionStarted {
        conversation_id: String,
        trigger: String,
        focus: Option<String>,
    },
    CompactionSettled {
        conversation_id: String,
        trigger: String,
        compacted: bool,
        before_tokens: Option<u64>,
        after_tokens: Option<u64>,
    },
    ContextUpdated(ContextInfo),
    UsageUpdated(PromptUsage),
    TaskBoardUpdated {
        conversation_id: String,
        rev: Option<u64>,
        active_headline: Option<String>,
        todos: Vec<TodoItem>,
    },
    AgentChanged {
        session_id: String,
        agent_name: String,
    },
    BehaviorChanged {
        session_id: String,
        behavior: BehaviorId,
    },
    BehaviorAvailabilityChanged(BehaviorAvailability),
    ModelChanged {
        session_id: String,
        model_id: String,
        effort: Option<ReasoningEffort>,
    },
    PermissionModeChanged {
        session_id: String,
        mode: PermissionMode,
    },
    /// Authoritative session title updated (prompt fallback, async LLM generation, or manual rename).
    SessionTitleUpdated {
        session_id: String,
        title: String,
        is_manual: bool,
    },
    GoalUpdated(Option<GoalState>),
    QueueUpdated(Vec<DraftQueueItem>),
    ScheduledTasksUpdated(Vec<ScheduledTask>),
    BackgroundTasksUpdated(Vec<MonitorTaskEntry>),
    MonitorEventLogged {
        task_id: String,
        description: String,
        raw_text: String,
    },
    /// Aggregate background MCP initialization progress across enabled servers.
    McpInitProgress {
        connected: usize,
        total: usize,
        ready: usize,
    },
    /// Live MCP server catalog updated (async handshake settled, tools/list_changed, or toggle).
    McpServersUpdated(McpServersListResponse),
    /// Effective skills catalog updated via hot-reload or session/global toggle.
    SkillsUpdated {
        skills: Vec<SkillInfo>,
        session_overrides: BTreeMap<String, TriStateOverride>,
    },
    /// Effective hooks catalog updated via hot-reload or session/global toggle.
    HooksUpdated(HooksListResponse),
    /// Model catalog refreshed via hot-reload.
    ModelsUpdated(SessionModelState),
    /// One or more configuration domains hot-reloaded from disk.
    ConfigReloaded {
        domains: Vec<ConfigDomain>,
    },
    /// Non-fatal hot-reload warning (e.g., temporary TOML syntax error during manual edit).
    ConfigReloadWarning {
        message: String,
    },
    /// Solaris `tools_changed` watch event projected from `update_surface` or `set_overrides`.
    ToolsChanged {
        source: String,
        generation: u64,
        changed_groups: Vec<String>,
        changed_tools: Vec<String>,
    },
}

/// Broadcast envelope tagging session-scoped [`RuntimeEvent`]s with their owning root `session_id`
/// while leaving global events (`McpInitProgress`, `ConfigReloaded`, etc.) with `session_id: None`.
#[derive(Debug, Clone)]
pub struct RuntimeEventEnvelope {
    pub session_id: Option<String>,
    pub event: RuntimeEvent,
}

impl RuntimeEventEnvelope {
    pub fn global(event: RuntimeEvent) -> Self {
        Self {
            session_id: None,
            event,
        }
    }

    pub fn session(session_id: impl Into<String>, event: RuntimeEvent) -> Self {
        Self {
            session_id: Some(session_id.into()),
            event,
        }
    }
}

/// Thin cloneable emitter that stamps every emitted [`RuntimeEvent`] with a fixed `session_id`
/// (or `None` for global runtime events) onto the shared broadcast channel.
#[derive(Debug, Clone)]
pub struct RuntimeEventSender {
    tx: tokio::sync::broadcast::Sender<RuntimeEventEnvelope>,
    session_id: Option<String>,
}

impl RuntimeEventSender {
    pub fn new(tx: tokio::sync::broadcast::Sender<RuntimeEventEnvelope>) -> Self {
        Self {
            tx,
            session_id: None,
        }
    }

    pub fn scoped(&self, session_id: impl Into<String>) -> Self {
        Self {
            tx: self.tx.clone(),
            session_id: Some(session_id.into()),
        }
    }

    pub fn send(
        &self,
        event: RuntimeEvent,
    ) -> Result<usize, tokio::sync::broadcast::error::SendError<RuntimeEventEnvelope>> {
        self.tx.send(RuntimeEventEnvelope {
            session_id: self.session_id.clone(),
            event,
        })
    }

    pub fn send_for(
        &self,
        session_id: impl Into<String>,
        event: RuntimeEvent,
    ) -> Result<usize, tokio::sync::broadcast::error::SendError<RuntimeEventEnvelope>> {
        self.tx
            .send(RuntimeEventEnvelope::session(session_id, event))
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<RuntimeEventEnvelope> {
        self.tx.subscribe()
    }
}
