//! Strongly-typed in-process event, snapshot, and HITL interaction contracts
//! emitted by `grow-runtime` to `pager`, `pager-minimal`, and `grow -p` headless.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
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

/// Discriminated Solaris `v2.0.1` `recall_context` execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecallContextMode {
    Search,
    Range,
    MessageSlice,
    Unknown,
}

/// Normalized presentation projection of a Solaris `v2.0.1` 3-mode `recall_context` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallContextProjection {
    pub mode: RecallContextMode,
    /// Header separator (`':'` for Search, `'·'` for Range and MessageSlice).
    pub separator: &'static str,
    /// Unclamped semantic subject (query text, unit range, or message/call coordinate).
    pub subject: Option<String>,
    /// Concise spinner / child-conversation activity description.
    pub activity_label: String,
    /// Status badge text while the call is in progress.
    pub pending_status: String,
    /// Status badge text once the call has completed cleanly.
    pub completed_status: String,
    /// Unescaped raw UTF-8 slice text when `mode == MessageSlice`.
    pub slice_text: Option<String>,
}

fn format_recall_bytes(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn trimmed_json_str<'a>(val: Option<&'a serde_json::Value>, key: &str) -> Option<&'a str> {
    val?.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// Project Solaris `v2.0.1` `recall_context` `raw_input` and `raw_output` across Search, Range,
/// and MessageSlice modes into human-readable header, activity, pagination, and slice text fields.
pub fn project_recall_context(
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> RecallContextProjection {
    let mode = match trimmed_json_str(raw_output, "mode") {
        Some("search") => RecallContextMode::Search,
        Some("range") => RecallContextMode::Range,
        Some("message_slice") => RecallContextMode::MessageSlice,
        _ => {
            if trimmed_json_str(raw_input, "query")
                .or_else(|| trimmed_json_str(raw_input, "prompt"))
                .or_else(|| trimmed_json_str(raw_input, "question"))
                .is_some()
            {
                RecallContextMode::Search
            } else if trimmed_json_str(raw_input, "startUnitId").is_some() {
                RecallContextMode::Range
            } else if raw_input
                .and_then(|v| v.get("messageIndex"))
                .and_then(serde_json::Value::as_u64)
                .or_else(|| {
                    raw_output
                        .and_then(|v| v.get("messageIndex"))
                        .and_then(serde_json::Value::as_u64)
                })
                .is_some()
            {
                RecallContextMode::MessageSlice
            } else {
                RecallContextMode::Unknown
            }
        }
    };

    match mode {
        RecallContextMode::Search => {
            let query = trimmed_json_str(raw_input, "query")
                .or_else(|| trimmed_json_str(raw_output, "query"))
                .or_else(|| trimmed_json_str(raw_input, "prompt"))
                .or_else(|| trimmed_json_str(raw_input, "question"))
                .map(str::to_owned);
            let completed_status = match trimmed_json_str(raw_output, "status") {
                Some("no_compacted_history") => "No compacted history".to_owned(),
                _ => {
                    let counts = raw_output.and_then(|out| {
                        let returned = out.get("hits")?.as_array()?.len();
                        let total = out
                            .get("totalMatched")
                            .and_then(serde_json::Value::as_u64)
                            .and_then(|n| usize::try_from(n).ok())
                            .unwrap_or(returned);
                        Some((returned, total))
                    });
                    match counts {
                        Some((returned, total)) if returned < total => {
                            format!("{returned} of {total} results")
                        }
                        Some((1, _)) => "1 result".to_owned(),
                        Some((returned, _)) => format!("{returned} results"),
                        None => String::new(),
                    }
                }
            };
            RecallContextProjection {
                mode,
                separator: ": ",
                subject: query,
                activity_label: "Searching compacted context".to_owned(),
                pending_status: "Recalling".to_owned(),
                completed_status,
                slice_text: None,
            }
        }
        RecallContextMode::Range => {
            let start = trimmed_json_str(raw_input, "startUnitId");
            let end = trimmed_json_str(raw_input, "endUnitId");
            let subject = match (start, end) {
                (Some(s), Some(e)) if s != e => Some(format!("{s}..{e}")),
                (Some(s), _) => Some(s.to_owned()),
                (None, Some(e)) => Some(e.to_owned()),
                (None, None) => None,
            };
            let is_full = trimmed_json_str(raw_output, "detail")
                .or_else(|| trimmed_json_str(raw_input, "detail"))
                == Some("full");
            let base_status = raw_output
                .and_then(|out| {
                    let returned = out.get("units")?.as_array()?.len();
                    let remaining = out
                        .get("remainingUnits")
                        .and_then(serde_json::Value::as_u64);
                    let has_more = out
                        .get("hasMore")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    Some(match remaining {
                        Some(rem) if rem > 0 => {
                            let total = (returned as u64).saturating_add(rem);
                            format!("{returned} of {total} units")
                        }
                        _ if has_more => format!("{returned}+ units"),
                        _ if returned == 1 => "1 unit".to_owned(),
                        _ => format!("{returned} units"),
                    })
                })
                .unwrap_or_default();
            let completed_status = if !base_status.is_empty() && is_full {
                format!("{base_status} · full")
            } else {
                base_status
            };
            RecallContextProjection {
                mode,
                separator: " · ",
                subject,
                activity_label: "Reading compacted units".to_owned(),
                pending_status: "Recalling".to_owned(),
                completed_status,
                slice_text: None,
            }
        }
        RecallContextMode::MessageSlice => {
            let msg_idx = raw_input
                .and_then(|v| v.get("messageIndex"))
                .and_then(serde_json::Value::as_u64)
                .or_else(|| {
                    raw_output
                        .and_then(|v| v.get("messageIndex"))
                        .and_then(serde_json::Value::as_u64)
                });
            let arg_call_id = trimmed_json_str(raw_input, "callId").or_else(|| {
                (trimmed_json_str(raw_output, "role") == Some("assistant"))
                    .then(|| trimmed_json_str(raw_output, "callId"))
                    .flatten()
            });
            let subject = match (msg_idx, arg_call_id) {
                (Some(idx), Some(cid)) => Some(format!("msg #{idx} ({cid})")),
                (Some(idx), None) => Some(format!("msg #{idx}")),
                (None, Some(cid)) => Some(format!("call {cid}")),
                (None, None) => None,
            };
            let input_offset = raw_input
                .and_then(|v| v.get("offset"))
                .and_then(serde_json::Value::as_u64);
            let pending_status = match input_offset {
                Some(off) if off > 0 => format!("Recalling from {}", format_recall_bytes(off)),
                _ => "Recalling".to_owned(),
            };
            let oversized = raw_output
                .and_then(|v| v.get("oversized"))
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let slice_raw = raw_output
                .and_then(|v| v.get("text"))
                .and_then(serde_json::Value::as_str);
            let completed_status = if oversized {
                "Oversized arguments".to_owned()
            } else if let Some(out) = raw_output {
                let next_offset = out.get("nextOffset").and_then(serde_json::Value::as_u64);
                let total_bytes = out.get("totalBytes").and_then(serde_json::Value::as_u64);
                let done = out.get("done").and_then(serde_json::Value::as_bool);
                let slice_len = slice_raw.map(|s| s.len() as u64);
                let start = out
                    .get("offset")
                    .and_then(serde_json::Value::as_u64)
                    .or(input_offset)
                    .unwrap_or_else(|| {
                        next_offset
                            .zip(slice_len)
                            .map(|(n, len)| n.saturating_sub(len))
                            .unwrap_or(0)
                    });
                match (next_offset, total_bytes, done) {
                    (Some(next), Some(total), Some(true)) => {
                        if start > 0 {
                            format!(
                                "{}–{} · done",
                                format_recall_bytes(start),
                                format_recall_bytes(next.min(total))
                            )
                        } else {
                            format!("{} · done", format_recall_bytes(total))
                        }
                    }
                    (Some(next), Some(total), _) => format!(
                        "{}–{} / {}",
                        format_recall_bytes(start),
                        format_recall_bytes(next),
                        format_recall_bytes(total)
                    ),
                    (Some(next), None, Some(true)) => format!("{} · done", format_recall_bytes(next)),
                    (Some(next), None, _) => {
                        format!("{}–{}", format_recall_bytes(start), format_recall_bytes(next))
                    }
                    (None, Some(total), Some(true)) => {
                        format!("{} · done", format_recall_bytes(total))
                    }
                    _ => String::new(),
                }
            } else {
                String::new()
            };
            let slice_text = slice_raw.filter(|s| !s.is_empty()).map(str::to_owned);
            RecallContextProjection {
                mode,
                separator: " · ",
                subject,
                activity_label: "Reading compacted message".to_owned(),
                pending_status,
                completed_status,
                slice_text,
            }
        }
        RecallContextMode::Unknown => RecallContextProjection {
            mode,
            separator: ": ",
            subject: None,
            activity_label: "Recalling context".to_owned(),
            pending_status: "Recalling".to_owned(),
            completed_status: String::new(),
            slice_text: None,
        },
    }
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
        prompt_id: Option<String>,
    },
    TurnCompleted {
        conversation_id: String,
        turn_id: String,
        prompt_id: Option<String>,
        usage: PromptUsage,
        structured_output: Option<serde_json::Value>,
    },
    TurnFailed {
        conversation_id: String,
        turn_id: String,
        prompt_id: Option<String>,
        code: String,
        message: String,
    },
    TurnCancelled {
        conversation_id: String,
        turn_id: String,
        prompt_id: Option<String>,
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

/// Authoritative data for a durably completed root (`"main"`) turn collected during
/// lag or `slow-observer` reconciliation.
#[derive(Debug, Clone)]
pub struct ReconciledCompletedTurn {
    pub turn_id: String,
    pub usage: PromptUsage,
    pub structured_output: Option<serde_json::Value>,
    pub assistant_messages: Vec<TranscriptMessage>,
}

/// Authoritative data for a durably failed root (`"main"`) turn collected during
/// lag or `slow-observer` reconciliation.
#[derive(Debug, Clone)]
pub struct ReconciledFailedTurn {
    pub turn_id: String,
    pub code: String,
    pub message: String,
    pub usage: PromptUsage,
}

/// Authoritative data for a durably cancelled root (`"main"`) turn collected during
/// lag or `slow-observer` reconciliation.
#[derive(Debug, Clone)]
pub struct ReconciledCancelledTurn {
    pub turn_id: String,
    pub usage: PromptUsage,
}

/// Authoritative post-baseline root (`"main"`) turn state inspected directly from Solaris
/// storage so headless recovery never hangs or misattributes prior turns after lag or
/// `WatchStream` `slow-observer` reconnects.
#[derive(Debug, Clone)]
pub enum MainTurnReconcileState {
    Active,
    Completed(Box<ReconciledCompletedTurn>),
    Failed(Box<ReconciledFailedTurn>),
    Cancelled(Box<ReconciledCancelledTurn>),
}

/// Default per-subscriber item budget for unread streaming delta frames
/// (`TextDelta`, `ReasoningDelta`, `ToolProgress`).
pub const DEFAULT_SUBSCRIBER_MAX_DELTA_ITEMS: usize = 4096;
/// Default per-subscriber payload byte budget for unread streaming delta frames (8 MiB).
pub const DEFAULT_SUBSCRIBER_MAX_DELTA_BYTES: usize = 8 * 1024 * 1024;
/// Maximum payload bytes for a single coalesced `TextDelta` or `ReasoningDelta` frame (256 KiB).
pub const DEFAULT_MAX_COALESCED_DELTA_BYTES: usize = 256 * 1024;
/// Maximum number of live trailing delta slots scanned when coalescing concurrent streams
/// behind the latest non-delta control barrier.
const COALESCE_SCAN_WINDOW: usize = 64;
/// Minimum tombstones before linear queue compaction runs (amortized O(1)).
const TOMBSTONE_COMPACT_THRESHOLD: usize = 1024;

/// Per-subscriber streaming delta bounds for [`RuntimeEventReceiver`].
///
/// Non-delta control, lifecycle, tool-state, queue, interaction, and snapshot events are never
/// evicted by these limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeEventChannelConfig {
    pub max_delta_items: usize,
    pub max_delta_bytes: usize,
    pub max_coalesced_delta_bytes: usize,
}

impl Default for RuntimeEventChannelConfig {
    fn default() -> Self {
        Self {
            max_delta_items: DEFAULT_SUBSCRIBER_MAX_DELTA_ITEMS,
            max_delta_bytes: DEFAULT_SUBSCRIBER_MAX_DELTA_BYTES,
            max_coalesced_delta_bytes: DEFAULT_MAX_COALESCED_DELTA_BYTES,
        }
    }
}

/// Error returned by [`RuntimeEventReceiver::recv`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeRecvError {
    /// One or more unread streaming delta frames (`TextDelta`, `ReasoningDelta`, `ToolProgress`)
    /// were shed to enforce subscriber memory bounds. All non-delta control/lifecycle/state
    /// events remain queued in exact FIFO order for subsequent receives.
    Lagged(u64),
    /// All [`RuntimeEventSender`] handles were dropped and no queued events remain.
    Closed,
}

impl fmt::Display for RuntimeRecvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lagged(n) => write!(f, "runtime event receiver shed {n} streaming delta(s)"),
            Self::Closed => write!(f, "runtime event channel closed"),
        }
    }
}

impl std::error::Error for RuntimeRecvError {}

/// Error returned by [`RuntimeEventReceiver::try_recv`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeTryRecvError {
    Empty,
    Lagged(u64),
    Closed,
}

impl fmt::Display for RuntimeTryRecvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "runtime event channel empty"),
            Self::Lagged(n) => write!(f, "runtime event receiver shed {n} streaming delta(s)"),
            Self::Closed => write!(f, "runtime event channel closed"),
        }
    }
}

impl std::error::Error for RuntimeTryRecvError {}

/// Return payload byte length for sheddable/coalesceable streaming delta events, or `None`
/// for non-droppable control/lifecycle/state events.
fn streaming_delta_bytes(event: &RuntimeEvent) -> Option<usize> {
    match event {
        RuntimeEvent::TextDelta { delta, .. } | RuntimeEvent::ReasoningDelta { delta, .. } => {
            Some(delta.len())
        }
        RuntimeEvent::ToolProgress { message, .. } => Some(message.len()),
        _ => None,
    }
}

#[derive(Default)]
struct SubscriberQueue {
    /// Monotonic slot sequence number of `items[0]`.
    head_seq: u64,
    /// FIFO queue of live events (`Some`) and O(1) evicted streaming delta tombstones (`None`).
    /// Invariant: `items.front()` is never `Some(None)`.
    items: VecDeque<Option<RuntimeEventEnvelope>>,
    /// FIFO index of `(slot_seq, payload_bytes)` for every live streaming delta in `items`.
    live_deltas: VecDeque<(u64, usize)>,
    delta_bytes: usize,
    tombstones: usize,
    pending_delta_lag: u64,
    closed: bool,
}

impl SubscriberQueue {
    fn trim_leading_tombstones(&mut self) {
        while matches!(self.items.front(), Some(None)) {
            self.items.pop_front();
            self.head_seq = self.head_seq.wrapping_add(1);
            self.tombstones = self.tombstones.saturating_sub(1);
        }
    }

    fn compact(&mut self) {
        let live_cap = self.items.len().saturating_sub(self.tombstones);
        let mut new_items = VecDeque::with_capacity(live_cap);
        let mut new_live_deltas = VecDeque::with_capacity(self.live_deltas.len());
        let mut recomputed_bytes = 0usize;
        for env in self.items.drain(..).flatten() {
            let seq = new_items.len() as u64;
            if let Some(bytes) = streaming_delta_bytes(&env.event) {
                new_live_deltas.push_back((seq, bytes));
                recomputed_bytes = recomputed_bytes.saturating_add(bytes);
            }
            new_items.push_back(Some(env));
        }
        debug_assert_eq!(self.delta_bytes, recomputed_bytes);
        self.head_seq = 0;
        self.items = new_items;
        self.live_deltas = new_live_deltas;
        self.delta_bytes = recomputed_bytes;
        self.tombstones = 0;
    }

    fn evict_oldest_delta(&mut self) -> bool {
        let Some((evict_seq, evict_bytes)) = self.live_deltas.pop_front() else {
            return false;
        };
        let idx = evict_seq.wrapping_sub(self.head_seq) as usize;
        debug_assert!(idx < self.items.len() && self.items[idx].is_some());
        if idx < self.items.len() && self.items[idx].is_some() {
            self.items[idx] = None;
            self.tombstones = self.tombstones.saturating_add(1);
        }
        self.delta_bytes = self.delta_bytes.saturating_sub(evict_bytes);
        self.pending_delta_lag = self.pending_delta_lag.saturating_add(1);
        self.trim_leading_tombstones();
        true
    }

    fn try_coalesce(
        &mut self,
        incoming_slot: &mut Option<RuntimeEventEnvelope>,
        cfg: RuntimeEventChannelConfig,
    ) -> bool {
        let incoming = incoming_slot.as_ref().expect("incoming envelope present");
        let mut scanned_live = 0usize;
        let mut matched_slot: Option<usize> = None;

        for idx in (0..self.items.len()).rev() {
            let Some(existing) = self.items[idx].as_ref() else {
                continue;
            };
            scanned_live += 1;
            if scanned_live > COALESCE_SCAN_WINDOW {
                break;
            }
            if streaming_delta_bytes(&existing.event).is_none() {
                // Strict global barrier: never coalesce across any control/lifecycle/state event.
                break;
            }
            if existing.session_id != incoming.session_id {
                continue;
            }
            match (&existing.event, &incoming.event) {
                (
                    RuntimeEvent::TextDelta {
                        conversation_id: c1,
                        turn_id: t1,
                        request_ref: r1,
                        attempt: a1,
                        delta: d1,
                    },
                    RuntimeEvent::TextDelta {
                        conversation_id: c2,
                        turn_id: t2,
                        request_ref: r2,
                        attempt: a2,
                        delta: d2,
                    },
                ) if c1 == c2 => {
                    if t1 == t2
                        && r1 == r2
                        && a1 == a2
                        && d1.len().saturating_add(d2.len()) <= cfg.max_coalesced_delta_bytes
                        && self.delta_bytes.saturating_add(d2.len()) <= cfg.max_delta_bytes
                    {
                        matched_slot = Some(idx);
                    }
                    break;
                }
                (
                    RuntimeEvent::ReasoningDelta {
                        conversation_id: c1,
                        turn_id: t1,
                        request_ref: r1,
                        attempt: a1,
                        delta: d1,
                    },
                    RuntimeEvent::ReasoningDelta {
                        conversation_id: c2,
                        turn_id: t2,
                        request_ref: r2,
                        attempt: a2,
                        delta: d2,
                    },
                ) if c1 == c2 => {
                    if t1 == t2
                        && r1 == r2
                        && a1 == a2
                        && d1.len().saturating_add(d2.len()) <= cfg.max_coalesced_delta_bytes
                        && self.delta_bytes.saturating_add(d2.len()) <= cfg.max_delta_bytes
                    {
                        matched_slot = Some(idx);
                    }
                    break;
                }
                (
                    RuntimeEvent::TextDelta {
                        conversation_id: c1,
                        ..
                    },
                    RuntimeEvent::ReasoningDelta {
                        conversation_id: c2,
                        ..
                    },
                )
                | (
                    RuntimeEvent::ReasoningDelta {
                        conversation_id: c1,
                        ..
                    },
                    RuntimeEvent::TextDelta {
                        conversation_id: c2,
                        ..
                    },
                ) if c1 == c2 => {
                    break;
                }
                (
                    RuntimeEvent::ToolProgress {
                        conversation_id: c1,
                        turn_id: t1,
                        call_id: id1,
                        message: m1,
                        ..
                    },
                    RuntimeEvent::ToolProgress {
                        conversation_id: c2,
                        turn_id: t2,
                        call_id: id2,
                        message: m2,
                        ..
                    },
                ) if c1 == c2 && t1 == t2 && id1 == id2 => {
                    let next_total = self
                        .delta_bytes
                        .saturating_sub(m1.len())
                        .saturating_add(m2.len());
                    if next_total <= cfg.max_delta_bytes {
                        matched_slot = Some(idx);
                    }
                    break;
                }
                _ => {}
            }
        }

        let Some(idx) = matched_slot else {
            return false;
        };
        let incoming = incoming_slot.take().expect("incoming envelope present");
        let seq = self.head_seq.wrapping_add(idx as u64);
        let new_len = match (
            &mut self.items[idx].as_mut().expect("matched live slot").event,
            incoming.event,
        ) {
            (
                RuntimeEvent::TextDelta { delta: d1, .. },
                RuntimeEvent::TextDelta { delta: d2, .. },
            )
            | (
                RuntimeEvent::ReasoningDelta { delta: d1, .. },
                RuntimeEvent::ReasoningDelta { delta: d2, .. },
            ) => {
                self.delta_bytes = self.delta_bytes.saturating_add(d2.len());
                d1.push_str(&d2);
                d1.len()
            }
            (
                RuntimeEvent::ToolProgress { message: m1, .. },
                RuntimeEvent::ToolProgress { message: m2, .. },
            ) => {
                self.delta_bytes = self
                    .delta_bytes
                    .saturating_sub(m1.len())
                    .saturating_add(m2.len());
                *m1 = m2;
                m1.len()
            }
            _ => unreachable!("matched_slot verified compatible streaming variant"),
        };
        let updated = self
            .live_deltas
            .iter_mut()
            .rev()
            .find(|(s, _)| *s == seq)
            .map(|(_, bytes)| *bytes = new_len);
        debug_assert!(
            updated.is_some(),
            "live_deltas must track every live streaming delta slot"
        );
        true
    }

    /// Push one envelope into this subscriber's ordered queue, returning `true` when the
    /// queue transitioned from empty/idle to readable so the caller should wake `Notify`.
    fn push(&mut self, env: RuntimeEventEnvelope, cfg: RuntimeEventChannelConfig) -> bool {
        let was_idle = self.items.is_empty() && self.pending_delta_lag == 0;
        if let Some(incoming_bytes) = streaming_delta_bytes(&env.event) {
            let mut incoming = Some(env);
            if self.try_coalesce(&mut incoming, cfg) {
                return was_idle && (!self.items.is_empty() || self.pending_delta_lag > 0);
            }
            let env = incoming.expect("not coalesced");
            if cfg.max_delta_items == 0
                || cfg.max_delta_bytes == 0
                || incoming_bytes > cfg.max_delta_bytes
            {
                self.pending_delta_lag = self.pending_delta_lag.saturating_add(1);
                return was_idle && (!self.items.is_empty() || self.pending_delta_lag > 0);
            }
            while self.live_deltas.len() >= cfg.max_delta_items
                || self.delta_bytes.saturating_add(incoming_bytes) > cfg.max_delta_bytes
            {
                if !self.evict_oldest_delta() {
                    break;
                }
            }
            let seq = self.head_seq.wrapping_add(self.items.len() as u64);
            self.items.push_back(Some(env));
            self.live_deltas.push_back((seq, incoming_bytes));
            self.delta_bytes = self.delta_bytes.saturating_add(incoming_bytes);
            if self.tombstones > TOMBSTONE_COMPACT_THRESHOLD
                && self.tombstones.saturating_mul(2) >= self.items.len()
            {
                self.compact();
            }
        } else {
            self.items.push_back(Some(env));
        }
        was_idle && (!self.items.is_empty() || self.pending_delta_lag > 0)
    }

    fn pop_next(&mut self) -> Result<RuntimeEventEnvelope, RuntimeTryRecvError> {
        if self.pending_delta_lag > 0 {
            let skipped = std::mem::take(&mut self.pending_delta_lag);
            return Err(RuntimeTryRecvError::Lagged(skipped));
        }
        self.trim_leading_tombstones();
        if let Some(slot) = self.items.pop_front() {
            let seq = self.head_seq;
            self.head_seq = self.head_seq.wrapping_add(1);
            let env = slot.expect("leading tombstones trimmed before pop");
            if let Some(bytes) = streaming_delta_bytes(&env.event) {
                let popped = self.live_deltas.pop_front();
                debug_assert_eq!(popped, Some((seq, bytes)));
                self.delta_bytes = self.delta_bytes.saturating_sub(bytes);
            }
            self.trim_leading_tombstones();
            if self.items.is_empty() {
                debug_assert!(
                    self.live_deltas.is_empty() && self.delta_bytes == 0 && self.tombstones == 0
                );
                self.head_seq = 0;
                if self.items.capacity() > 4096 {
                    self.items.shrink_to(256);
                }
                if self.live_deltas.capacity() > 4096 {
                    self.live_deltas.shrink_to(256);
                }
            }
            return Ok(env);
        }
        if self.closed {
            Err(RuntimeTryRecvError::Closed)
        } else {
            Err(RuntimeTryRecvError::Empty)
        }
    }
}

struct SubscriberInner {
    config: RuntimeEventChannelConfig,
    state: Mutex<SubscriberQueue>,
    notify: Notify,
}

#[derive(Default)]
struct EventHub {
    subscribers: Mutex<Vec<Weak<SubscriberInner>>>,
}

impl Drop for EventHub {
    fn drop(&mut self) {
        let subs = std::mem::take(self.subscribers.get_mut());
        for weak in subs {
            if let Some(sub) = weak.upgrade() {
                {
                    let mut q = sub.state.lock();
                    q.closed = true;
                }
                sub.notify.notify_one();
            }
        }
    }
}

/// Ordered per-subscriber receiver returned by [`RuntimeEventSender::subscribe`] and
/// [`crate::RuntimeController::subscribe`].
///
/// Guarantees exact FIFO ordering between streaming deltas and control/lifecycle events:
/// streaming deltas (`TextDelta`, `ReasoningDelta`, `ToolProgress`) may coalesce in place behind
/// control barriers or shed when per-subscriber bounds are exceeded, while non-delta events are
/// never dropped and never overtake preceding retained deltas.
pub struct RuntimeEventReceiver {
    inner: Arc<SubscriberInner>,
}

impl fmt::Debug for RuntimeEventReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeEventReceiver")
            .field("config", &self.inner.config)
            .finish()
    }
}

impl RuntimeEventReceiver {
    /// Attempt to receive the next event without awaiting.
    pub fn try_recv(&mut self) -> Result<RuntimeEventEnvelope, RuntimeTryRecvError> {
        self.inner.state.lock().pop_next()
    }

    /// Receive the next event in FIFO order.
    ///
    /// Cancel-safe for use inside `tokio::select!`: no queue state is mutated until an item,
    /// lag notification, or close signal is synchronously returned.
    pub async fn recv(&mut self) -> Result<RuntimeEventEnvelope, RuntimeRecvError> {
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            // Register waiter before inspecting the queue so a concurrent send cannot lose wakeups.
            notified.as_mut().enable();

            match self.inner.state.lock().pop_next() {
                Ok(env) => return Ok(env),
                Err(RuntimeTryRecvError::Lagged(skipped)) => {
                    return Err(RuntimeRecvError::Lagged(skipped));
                }
                Err(RuntimeTryRecvError::Closed) => return Err(RuntimeRecvError::Closed),
                Err(RuntimeTryRecvError::Empty) => {}
            }

            notified.await;
        }
    }
}

/// Thin cloneable emitter that stamps every emitted [`RuntimeEvent`] with a fixed `session_id`
/// (or `None` for global runtime events) onto the ordered per-subscriber event hub.
#[derive(Clone)]
pub struct RuntimeEventSender {
    hub: Arc<EventHub>,
    default_config: RuntimeEventChannelConfig,
    session_id: Option<String>,
}

impl fmt::Debug for RuntimeEventSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeEventSender")
            .field("session_id", &self.session_id)
            .field("default_config", &self.default_config)
            .finish()
    }
}

impl Default for RuntimeEventSender {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeEventSender {
    pub fn new() -> Self {
        Self::with_config(RuntimeEventChannelConfig::default())
    }

    pub fn with_config(default_config: RuntimeEventChannelConfig) -> Self {
        Self {
            hub: Arc::new(EventHub::default()),
            default_config,
            session_id: None,
        }
    }

    pub fn scoped(&self, session_id: impl Into<String>) -> Self {
        Self {
            hub: Arc::clone(&self.hub),
            default_config: self.default_config,
            session_id: Some(session_id.into()),
        }
    }

    fn dispatch(&self, env: RuntimeEventEnvelope) -> usize {
        let live: Vec<Arc<SubscriberInner>> = {
            let mut subs = self.hub.subscribers.lock();
            let mut active = Vec::with_capacity(subs.len());
            subs.retain(|weak| {
                if let Some(arc) = weak.upgrade() {
                    active.push(arc);
                    true
                } else {
                    false
                }
            });
            active
        };
        let count = live.len();
        if count == 0 {
            return 0;
        }
        let mut envelope = Some(env);
        for (idx, sub) in live.into_iter().enumerate() {
            let item = if idx + 1 == count {
                envelope.take().expect("last subscriber takes ownership")
            } else {
                envelope
                    .as_ref()
                    .expect("envelope available for clone")
                    .clone()
            };
            let should_notify = {
                let mut q = sub.state.lock();
                q.push(item, sub.config)
            };
            if should_notify {
                sub.notify.notify_one();
            }
        }
        count
    }

    pub fn send(&self, event: RuntimeEvent) -> usize {
        self.dispatch(RuntimeEventEnvelope {
            session_id: self.session_id.clone(),
            event,
        })
    }

    pub fn send_for(&self, session_id: impl Into<String>, event: RuntimeEvent) -> usize {
        self.dispatch(RuntimeEventEnvelope::session(session_id, event))
    }

    pub fn subscribe(&self) -> RuntimeEventReceiver {
        self.subscribe_with_config(self.default_config)
    }

    pub fn subscribe_with_config(&self, config: RuntimeEventChannelConfig) -> RuntimeEventReceiver {
        let inner = Arc::new(SubscriberInner {
            config,
            state: Mutex::new(SubscriberQueue::default()),
            notify: Notify::new(),
        });
        let mut subs = self.hub.subscribers.lock();
        subs.retain(|w| w.strong_count() > 0);
        subs.push(Arc::downgrade(&inner));
        RuntimeEventReceiver { inner }
    }

    /// Return the number of live (undropped) subscribers currently attached to this hub.
    pub fn subscriber_count(&self) -> usize {
        let mut subs = self.hub.subscribers.lock();
        subs.retain(|w| w.strong_count() > 0);
        subs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_delta(cid: &str, turn_id: &str, delta: &str) -> RuntimeEvent {
        RuntimeEvent::TextDelta {
            conversation_id: cid.to_owned(),
            turn_id: turn_id.to_owned(),
            request_ref: Some("req-1".to_owned()),
            attempt: Some(1),
            delta: delta.to_owned(),
        }
    }

    fn reasoning_delta(cid: &str, turn_id: &str, delta: &str) -> RuntimeEvent {
        RuntimeEvent::ReasoningDelta {
            conversation_id: cid.to_owned(),
            turn_id: turn_id.to_owned(),
            request_ref: Some("req-1".to_owned()),
            attempt: Some(1),
            delta: delta.to_owned(),
        }
    }

    fn turn_completed(cid: &str, turn_id: &str) -> RuntimeEvent {
        RuntimeEvent::TurnCompleted {
            conversation_id: cid.to_owned(),
            turn_id: turn_id.to_owned(),
            prompt_id: Some("p-1".to_owned()),
            usage: PromptUsage::default(),
            structured_output: None,
        }
    }

    #[test]
    fn heavy_delta_burst_coalesces_without_dropping_or_reordering_turn_completed() {
        let tx = RuntimeEventSender::new().scoped("sess-1");
        let mut rx = tx.subscribe();

        tx.send(RuntimeEvent::TurnStarted {
            conversation_id: "main".into(),
            turn_id: "t-1".into(),
            prompt_id: Some("p-1".into()),
        });

        let mut expected_text = String::new();
        let mut expected_child = String::new();
        for i in 0..5_000 {
            let chunk = format!("m{i}-");
            expected_text.push_str(&chunk);
            tx.send(text_delta("main", "t-1", &chunk));

            let child_chunk = format!("c{i}-");
            expected_child.push_str(&child_chunk);
            tx.send(text_delta("child-1", "ct-1", &child_chunk));

            tx.send(RuntimeEvent::ToolProgress {
                conversation_id: "main".into(),
                turn_id: "t-1".into(),
                call_id: "call-1".into(),
                tool_name: "bash".into(),
                message: format!("step {i}"),
            });
        }
        tx.send(RuntimeEvent::QueueUpdated(Vec::new()));
        tx.send(text_delta("main", "t-1", "TAIL"));
        expected_text.push_str("TAIL");
        tx.send(turn_completed("main", "t-1"));

        let mut got_started = false;
        let mut got_queue_updated = false;
        let mut got_completed = false;
        let mut observed_text = String::new();
        let mut observed_child = String::new();
        let mut last_progress = None;
        let mut total_events = 0usize;

        loop {
            match rx.try_recv() {
                Ok(env) => {
                    assert_eq!(env.session_id.as_deref(), Some("sess-1"));
                    total_events += 1;
                    match env.event {
                        RuntimeEvent::TurnStarted { .. } => {
                            assert!(observed_text.is_empty());
                            got_started = true;
                        }
                        RuntimeEvent::TextDelta {
                            conversation_id,
                            delta,
                            ..
                        } => {
                            assert!(
                                !got_completed,
                                "TurnCompleted must NEVER overtake preceding TextDelta"
                            );
                            if conversation_id == "main" {
                                if got_queue_updated {
                                    assert_eq!(delta, "TAIL");
                                }
                                observed_text.push_str(&delta);
                            } else if conversation_id == "child-1" {
                                observed_child.push_str(&delta);
                            }
                        }
                        RuntimeEvent::ToolProgress { message, .. } => {
                            assert!(!got_completed);
                            last_progress = Some(message);
                        }
                        RuntimeEvent::QueueUpdated(_) => {
                            assert!(!got_completed);
                            assert!(!observed_text.ends_with("TAIL"));
                            got_queue_updated = true;
                        }
                        RuntimeEvent::TurnCompleted { .. } => {
                            assert_eq!(
                                observed_text, expected_text,
                                "all text deltas including TAIL must precede TurnCompleted"
                            );
                            got_completed = true;
                        }
                        other => panic!("unexpected event: {other:?}"),
                    }
                }
                Err(RuntimeTryRecvError::Empty) => break,
                Err(other) => panic!("heavy coalesced burst must not lag or close: {other:?}"),
            }
        }

        assert!(got_started && got_queue_updated && got_completed);
        assert_eq!(observed_text, expected_text);
        assert_eq!(observed_child, expected_child);
        assert_eq!(last_progress.as_deref(), Some("step 4999"));
        assert!(
            total_events < 20,
            "15,000+ streaming bursts should coalesce into <20 frames, got {total_events}"
        );
    }

    #[test]
    fn coalescing_respects_reasoning_text_and_attempt_boundaries() {
        let tx = RuntimeEventSender::new().scoped("sess-1");
        let mut rx = tx.subscribe();

        tx.send(reasoning_delta("main", "t-1", "r1"));
        tx.send(reasoning_delta("main", "t-1", "r2"));
        tx.send(text_delta("main", "t-1", "a1"));
        tx.send(text_delta("main", "t-1", "a2"));
        tx.send(reasoning_delta("main", "t-1", "r3"));
        tx.send(RuntimeEvent::AttemptRetry {
            conversation_id: "main".into(),
            turn_id: Some("t-1".into()),
            request_ref: "req-1".into(),
            purpose: "turn".into(),
            model: "m".into(),
            failed_attempt: 1,
            next_attempt: 2,
            max_attempts: 3,
            delay_ms: 10,
            code: "transport".into(),
            had_delta: true,
            detail: None,
        });
        tx.send(RuntimeEvent::TextDelta {
            conversation_id: "main".into(),
            turn_id: "t-1".into(),
            request_ref: Some("req-1".into()),
            attempt: Some(2),
            delta: "clean".into(),
        });

        let mut seq = Vec::new();
        while let Ok(env) = rx.try_recv() {
            match env.event {
                RuntimeEvent::ReasoningDelta { delta, .. } => seq.push(format!("R:{delta}")),
                RuntimeEvent::TextDelta { delta, attempt, .. } => {
                    seq.push(format!("T:{attempt:?}:{delta}"))
                }
                RuntimeEvent::AttemptRetry { .. } => seq.push("RETRY".into()),
                _ => {}
            }
        }
        assert_eq!(
            seq,
            vec!["R:r1r2", "T:Some(1):a1a2", "R:r3", "RETRY", "T:Some(2):clean"]
        );
    }

    #[test]
    fn forced_delta_overflow_sheds_only_deltas_preserves_control_fifo_and_compacts_tombstones() {
        let tx = RuntimeEventSender::new().scoped("sess-overflow");
        let mut rx = tx.subscribe_with_config(RuntimeEventChannelConfig {
            max_delta_items: 2,
            max_delta_bytes: 32,
            max_coalesced_delta_bytes: 8,
        });

        tx.send(RuntimeEvent::TurnStarted {
            conversation_id: "main".into(),
            turn_id: "t-1".into(),
            prompt_id: Some("p-1".into()),
        });
        // Push > 2500 uncoalesceable 8-byte deltas so compaction triggers multiple times
        // while keeping non-delta control events anchored before, between, and after.
        for i in 0..1500 {
            tx.send(text_delta("main", "t-1", &format!("a{i:07}")));
        }
        tx.send(RuntimeEvent::ToolCallState {
            conversation_id: "main".into(),
            turn_id: "t-1".into(),
            call_id: "c-1".into(),
            call_ref: "ref-1".into(),
            tool_name: "bash".into(),
            status: ToolCallLifecycle::Completed,
            raw_input: None,
            raw_output: None,
            output_text: Some("ok".into()),
            diff_preview: None,
            schedule: None,
            is_error: false,
        });
        for i in 0..1500 {
            tx.send(text_delta("main", "t-1", &format!("b{i:07}")));
        }
        tx.send(turn_completed("main", "t-1"));

        // Verify queue internal memory stayed tightly bounded (compaction ran).
        {
            let q = rx.inner.state.lock();
            assert!(
                q.items.len() <= 2056,
                "tombstone compaction must bound queue length, got {}",
                q.items.len()
            );
            assert!(q.live_deltas.len() <= 2);
            assert!(q.delta_bytes <= 32);
        }

        // First receive reports lagged streaming delta count without discarding controls.
        let lagged = rx.try_recv().expect_err("expected lag notification");
        match lagged {
            RuntimeTryRecvError::Lagged(n) => assert!(n >= 2998, "expected >= 2998 shed, got {n}"),
            other => panic!("expected Lagged, got {other:?}"),
        }

        let mut order = Vec::new();
        while let Ok(env) = rx.try_recv() {
            match env.event {
                RuntimeEvent::TurnStarted { .. } => order.push("TurnStarted".to_owned()),
                RuntimeEvent::ToolCallState { .. } => order.push("ToolCallState".to_owned()),
                RuntimeEvent::TextDelta { delta, .. } => order.push(format!("Delta:{delta}")),
                RuntimeEvent::TurnCompleted { .. } => order.push("TurnCompleted".to_owned()),
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert_eq!(
            order,
            vec![
                "TurnStarted",
                "ToolCallState",
                "Delta:b0001498",
                "Delta:b0001499",
                "TurnCompleted"
            ],
            "all control events and surviving trailing deltas must arrive in strict FIFO order"
        );
    }

    #[tokio::test]
    async fn multi_subscriber_isolation_pruning_and_close_drain() {
        let tx = RuntimeEventSender::new().scoped("sess-multi");
        let mut fast = tx.subscribe();
        let slow = tx.subscribe_with_config(RuntimeEventChannelConfig {
            max_delta_items: 1,
            max_delta_bytes: 8,
            max_coalesced_delta_bytes: 4,
        });
        assert_eq!(tx.subscriber_count(), 2);

        // Drop slow subscriber and confirm pruning on send.
        drop(slow);
        assert_eq!(tx.send(text_delta("main", "t-1", "hello")), 1);
        assert_eq!(tx.subscriber_count(), 1);

        tx.send(turn_completed("main", "t-1"));
        drop(tx);

        // Fast subscriber drains queued events cleanly before observing Closed.
        let ev1 = fast.recv().await.expect("text delta");
        assert!(matches!(ev1.event, RuntimeEvent::TextDelta { ref delta, .. } if delta == "hello"));
        let ev2 = fast.recv().await.expect("turn completed");
        assert!(matches!(ev2.event, RuntimeEvent::TurnCompleted { .. }));
        assert_eq!(fast.recv().await.unwrap_err(), RuntimeRecvError::Closed);
    }

    #[test]
    fn oversized_single_delta_reports_lag_without_dropping_controls() {
        let tx = RuntimeEventSender::new().scoped("sess-oversized");
        let mut rx = tx.subscribe_with_config(RuntimeEventChannelConfig {
            max_delta_items: 4,
            max_delta_bytes: 16,
            max_coalesced_delta_bytes: 16,
        });

        tx.send(RuntimeEvent::TurnStarted {
            conversation_id: "main".into(),
            turn_id: "t-1".into(),
            prompt_id: None,
        });
        tx.send(text_delta("main", "t-1", "small"));
        // Single delta exceeds entire 16-byte budget: must shed only this delta.
        tx.send(text_delta("main", "t-1", "this-exceeds-16-bytes-easily"));
        tx.send(turn_completed("main", "t-1"));

        assert_eq!(rx.try_recv().unwrap_err(), RuntimeTryRecvError::Lagged(1));
        assert!(matches!(
            rx.try_recv().unwrap().event,
            RuntimeEvent::TurnStarted { .. }
        ));
        assert!(matches!(
            rx.try_recv().unwrap().event,
            RuntimeEvent::TextDelta { ref delta, .. } if delta == "small"
        ));
        assert!(matches!(
            rx.try_recv().unwrap().event,
            RuntimeEvent::TurnCompleted { .. }
        ));
        assert_eq!(rx.try_recv().unwrap_err(), RuntimeTryRecvError::Empty);
    }

    #[tokio::test]
    async fn recv_is_cancel_safe_under_select_and_concurrent_burst() {
        let tx = RuntimeEventSender::new().scoped("sess-cancel-safe");
        let mut rx = tx.subscribe();

        let producer = tokio::spawn({
            let tx = tx.clone();
            async move {
                tx.send(RuntimeEvent::TurnStarted {
                    conversation_id: "main".into(),
                    turn_id: "t-cs".into(),
                    prompt_id: None,
                });
                for i in 0..200 {
                    tx.send(text_delta("main", "t-cs", &format!("{i},")));
                    if i % 25 == 0 {
                        tokio::task::yield_now().await;
                    }
                }
                tx.send(turn_completed("main", "t-cs"));
            }
        });
        drop(tx);

        let mut got_started = false;
        let mut got_completed = false;
        let mut assembled = String::new();
        let mut ticker = tokio::time::interval(std::time::Duration::from_micros(200));

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        // Repeatedly cancel `rx.recv()` while producer streams concurrently.
                    }
                    res = rx.recv() => {
                        match res {
                            Ok(env) => match env.event {
                                RuntimeEvent::TurnStarted { .. } => got_started = true,
                                RuntimeEvent::TextDelta { delta, .. } => {
                                    assert!(!got_completed);
                                    assembled.push_str(&delta);
                                }
                                RuntimeEvent::TurnCompleted { .. } => {
                                    got_completed = true;
                                    break;
                                }
                                _ => {}
                            },
                            Err(err) => panic!("unexpected recv error: {err:?}"),
                        }
                    }
                }
            }
        })
        .await
        .expect("cancel-safe recv must complete");

        producer.await.unwrap();
        let expected: String = (0..200).map(|i| format!("{i},")).collect();
        assert!(got_started && got_completed);
        assert_eq!(assembled, expected);
    }
}
