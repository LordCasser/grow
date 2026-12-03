//! Streaming reducers that fold the agent event stream into NDJSON lines.
//! One `Reducer` impl per wire format, selected by [`reducer_for`]. This module
//! owns the shared [`StreamEvent`]/[`Reducer`] types; each format is a submodule.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::headless::OutputFormat;
use crate::event_model as proto;

mod streaming_json;
mod messages;

use self::streaming_json::StreamingJsonReducer;
use self::messages::MessagesReducer;

/// Per-response token usage reported on `ResponseCompleted` / `usage` lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ResponseUsage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub full_input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AutoCompactCancelReason {
    UserCancelled,
    BelowThreshold,
    NothingToCompact,
}

impl AutoCompactCancelReason {
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::UserCancelled => "Auto-compact cancelled.",
            Self::BelowThreshold => "Auto-compact skipped (below threshold).",
            Self::NothingToCompact => "Auto-compact skipped (nothing to compact).",
        }
    }
}

/// Serialize a wire line, degrading to an `error` line rather than panicking.
pub(crate) fn to_line<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value)
        .unwrap_or_else(|e| json!({"type": "error", "message": format!("serialize failed: {e}")}))
}

/// Merge the camelCase `structuredOutput`/`structuredOutputError` fields into a
/// terminal wire line: `Ok` stamps the value, `Err` stamps null plus the error.
pub(crate) fn attach_structured_output(
    target: &mut Value,
    structured: Option<Result<Value, String>>,
) {
    match structured {
        None => {}
        Some(Ok(value)) => target["structuredOutput"] = value,
        Some(Err(err)) => {
            target["structuredOutput"] = Value::Null;
            target["structuredOutputError"] = err.into();
        }
    }
}

/// Transport agnostic agent stream event, the single input every reducer folds.
pub(crate) enum StreamEvent {
    AgentMessage(String),
    AgentThought(String),
    ToolCall(ToolCallEvent),
    ToolCallUpdate(ToolCallUpdateEvent),
    Plan(Value),
    /// Session metadata; `skills` is the subset of `commands` that are skills.
    AvailableCommands {
        tools: Vec<String>,
        commands: Vec<String>,
        skills: Vec<String>,
    },
    Lifecycle(Lifecycle),
    /// One model response opened (Messages backend); carries real id, model, and input-side token counts.
    #[allow(dead_code)]
    ResponseStarted {
        message_id: Option<String>,
        model: Option<String>,
        input_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    },
    /// One reasoning block finished (Messages backend); carries its signature for in-order `signature_delta`.
    #[allow(dead_code)]
    ReasoningCompleted {
        signature: Option<String>,
    },
    /// One model response finished; carries its stop reason, id, usage, signature, and stop sequence.
    #[allow(dead_code)]
    ResponseCompleted {
        message_id: Option<String>,
        stop_reason: Option<String>,
        usage: Option<ResponseUsage>,
        signature: Option<String>,
        /// Provider's matched stop sequence; set only by the Messages reducer.
        stop_sequence: Option<String>,
    },
}

pub(crate) struct ToolCallEvent {
    pub(crate) tool_call_id: String,
    pub(crate) title: String,
    pub(crate) tool_kind: Option<String>,
    pub(crate) status: Option<proto::ToolCallStatus>,
    pub(crate) tool_name: String,
    pub(crate) is_skill: bool,
    pub(crate) raw_input: Value,
    pub(crate) raw_output: Option<Value>,
    pub(crate) content: Value,
    pub(crate) locations: Value,
}

pub(crate) struct ToolCallUpdateEvent {
    pub(crate) tool_call_id: String,
    pub(crate) status: Option<proto::ToolCallStatus>,
    pub(crate) content: Value,
    pub(crate) raw_output: Value,
    pub(crate) locations: Value,
}

#[allow(dead_code)]
pub(crate) enum Lifecycle {
    CompactStarted {
        percentage: u8,
    },
    CompactCompleted {
        pre_tokens: u64,
        async_compact: bool,
    },
    CompactFailed {
        error: String,
    },
    CompactCancelled(AutoCompactCancelReason),
    ImageCompressed {
        message: String,
    },
}

impl Lifecycle {
    /// The human-readable `plain` line for this lifecycle event.
    pub(crate) fn plain_message(&self) -> String {
        match self {
            Lifecycle::CompactStarted { percentage } if *percentage > 0 => {
                format!("Auto-compacting conversation ({percentage}% full)...")
            }
            Lifecycle::CompactStarted { .. } => "Auto-compacting conversation...".to_string(),
            Lifecycle::CompactCompleted {
                async_compact: true,
                ..
            } => "async compact applied.".to_string(),
            Lifecycle::CompactCompleted { .. } => "Conversation compacted.".to_string(),
            Lifecycle::CompactFailed { error } if error.trim().is_empty() => {
                "Auto-compact failed.".to_string()
            }
            Lifecycle::CompactFailed { error } => format!("Auto-compact failed: {error}"),
            Lifecycle::CompactCancelled(AutoCompactCancelReason::UserCancelled) => {
                "Auto-compact cancelled.".to_string()
            }
            Lifecycle::CompactCancelled(reason) => reason.description().to_string(),
            Lifecycle::ImageCompressed { message } => message.clone(),
        }
    }
}

/// The `streaming-json` wire token for a [`proto::ToolKind`].
pub(crate) fn tool_kind_wire(kind: proto::ToolKind) -> Option<String> {
    let token = match kind {
        proto::ToolKind::Read => "read",
        proto::ToolKind::Edit => "edit",
        proto::ToolKind::Delete => "delete",
        proto::ToolKind::Move => "move",
        proto::ToolKind::Search => "search",
        proto::ToolKind::Execute => "execute",
        proto::ToolKind::Think => "think",
        proto::ToolKind::Fetch => "fetch",
        proto::ToolKind::SwitchMode => "switch_mode",
        proto::ToolKind::Other => "other",
    };
    Some(token.to_string())
}

/// The `streaming-json` wire token for a [`proto::ToolCallStatus`].
pub(crate) fn tool_call_status_wire(status: proto::ToolCallStatus) -> Option<String> {
    let token = match status {
        proto::ToolCallStatus::Pending => "pending",
        proto::ToolCallStatus::InProgress => "in_progress",
        proto::ToolCallStatus::Completed => "completed",
        proto::ToolCallStatus::Failed => "failed",
    };
    Some(token.to_string())
}

/// Serialize a protocol value expected to be a JSON array, degrading to `[]` on failure.
fn json_array_or_empty<T: serde::Serialize>(value: &T) -> Value {
    match serde_json::to_value(value) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, "headless: failed to serialize protocol value; emitting []");
            json!([])
        }
    }
}

/// Canonical model-facing tool name from the `grow/tool` `_meta` envelope, else
/// the display title, else kind, else `"tool"`.
fn tool_name_from(meta: Option<&proto::Meta>, title: &str, kind: Option<&str>) -> String {
    if let Some(meta) = meta
        && let Some(name) = meta
            .get("grow/tool")
            .and_then(|v| v.get("name"))
            .and_then(|v| v.as_str())
        && !name.is_empty()
    {
        return name.to_string();
    }
    if !title.is_empty() {
        return title.to_string();
    }
    if let Some(kind) = kind
        && !kind.is_empty()
    {
        return kind.to_string();
    }
    "tool".to_string()
}

/// Canonical tool kind from the `grow/tool` `_meta` envelope, else the protocol `ToolCall.kind`.
fn tool_kind_from(meta: Option<&proto::Meta>, kind: proto::ToolKind) -> Option<String> {
    if let Some(meta) = meta
        && let Some(k) = meta
            .get("grow/tool")
            .and_then(|v| v.get("kind"))
            .and_then(|v| v.as_str())
        && !k.is_empty()
    {
        return Some(k.to_string());
    }
    tool_kind_wire(kind)
}

pub(crate) fn tool_call_event(tc: &proto::ToolCall) -> ToolCallEvent {
    let tool_kind = tool_kind_from(tc.meta.as_ref(), tc.kind);
    let tool_name = tool_name_from(tc.meta.as_ref(), &tc.title, tool_kind.as_deref());
    let is_skill = tc.meta.as_ref().is_some_and(|meta| {
        let identity = meta.get("grow/tool");
        identity
            .and_then(|value| value.get("kind"))
            .and_then(Value::as_str)
            == Some("skill")
            || identity
                .and_then(|value| value.get("name"))
                .and_then(Value::as_str)
                == Some("load_skill")
    });
    let raw_input = tc.raw_input.clone().unwrap_or(Value::Null);
    ToolCallEvent {
        tool_call_id: tc.tool_call_id.0.to_string(),
        title: tc.title.clone(),
        tool_kind,
        status: Some(tc.status),
        tool_name,
        is_skill,
        raw_input,
        raw_output: tc.raw_output.clone(),
        content: json_array_or_empty(&tc.content),
        locations: json_array_or_empty(&tc.locations),
    }
}

pub(crate) fn tool_call_update_event(tcu: &proto::ToolCallUpdate) -> ToolCallUpdateEvent {
    ToolCallUpdateEvent {
        tool_call_id: tcu.tool_call_id.0.to_string(),
        status: tcu.fields.status,
        content: tcu
            .fields
            .content
            .as_ref()
            .map_or_else(|| json!([]), json_array_or_empty),
        raw_output: tcu.fields.raw_output.clone().unwrap_or(Value::Null),
        locations: tcu
            .fields
            .locations
            .as_ref()
            .map_or_else(|| json!([]), json_array_or_empty),
    }
}

fn tools_from_meta(meta: Option<&proto::Meta>) -> Vec<String> {
    meta.and_then(|m| m.get("tools"))
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn command_names(commands: &[proto::AvailableCommand]) -> Vec<String> {
    commands.iter().map(|c| c.name.clone()).collect()
}

/// Skill names from the `AvailableCommandsUpdate`: commands stamped with `_meta.scope` + `_meta.path`.
pub(crate) fn skill_names(commands: &[proto::AvailableCommand]) -> Vec<String> {
    commands
        .iter()
        .filter(|c| {
            c.meta
                .as_ref()
                .is_some_and(|m| m.get("scope").is_some() && m.get("path").is_some())
        })
        .map(|c| c.name.clone())
        .collect()
}

/// Map a `SessionUpdate` to a [`StreamEvent`], or `None` for unsurfaced variants.
#[allow(dead_code)]
pub(crate) fn map_session_update(update: &proto::SessionUpdate) -> Option<StreamEvent> {
    Some(match update {
        proto::SessionUpdate::ToolCall(tc) => StreamEvent::ToolCall(tool_call_event(tc)),
        proto::SessionUpdate::ToolCallUpdate(tcu) => {
            StreamEvent::ToolCallUpdate(tool_call_update_event(tcu))
        }
        proto::SessionUpdate::Plan(p) => StreamEvent::Plan(json_array_or_empty(&p.entries)),
        proto::SessionUpdate::AvailableCommandsUpdate(u) => StreamEvent::AvailableCommands {
            tools: tools_from_meta(u.meta.as_ref()),
            commands: command_names(&u.available_commands),
            skills: skill_names(&u.available_commands),
        },
        _ => return None,
    })
}

/// Session facts known once the session is open.
pub(crate) struct SessionContext {
    pub session_id: String,
    pub model: Option<String>,
    pub cwd: String,
    pub permission_mode: Option<String>,
    pub mcp_servers: Vec<McpServer>,
    pub include_partial_messages: bool,
    /// The current model's total context window in tokens, when known.
    pub context_window: Option<u64>,
}

pub(crate) struct TurnEnd<'a> {
    pub stop_reason: &'a str,
    pub session_id: &'a str,
    pub request_id: &'a str,
    pub usage: Option<&'a Value>,
    pub structured_output: Option<Result<Value, String>>,
    pub result_text: &'a str,
    /// Total wall-clock for the run (`duration_ms` on the Messages `result`).
    pub duration_ms: u64,
}

/// One entry of the Messages API `system`/`init` `mcp_servers` list.
#[derive(Clone, Serialize)]
pub(crate) struct McpServer {
    pub name: String,
    pub status: String,
}

/// Folds the agent event stream into NDJSON lines for one wire format.
pub(crate) trait Reducer {
    fn begin(&mut self, _ctx: SessionContext) -> Vec<Value> {
        Vec::new()
    }

    fn reduce(&mut self, event: StreamEvent) -> Vec<Value>;

    #[cfg(test)]
    fn max_turns(&mut self) -> Vec<Value> {
        Vec::new()
    }

    fn finish(&mut self, end: &TurnEnd<'_>) -> Vec<Value>;

    /// Terminal error line(s). `stop_reason` is a Messages-only override (e.g. `max_tokens`); `None` keeps the fallback.
    fn error(
        &mut self,
        message: &str,
        usage: Option<&Value>,
        duration_ms: u64,
        stop_reason: Option<&str>,
    ) -> Vec<Value>;
}

/// The reducer for `format`, or `None` for `plain`/`json` (rendered directly).
pub(crate) fn reducer_for(format: OutputFormat) -> Option<Box<dyn Reducer>> {
    match format {
        OutputFormat::StreamingJson => Some(Box::new(StreamingJsonReducer)),
        OutputFormat::StreamingMessagesJson => Some(Box::new(MessagesReducer::new())),
        OutputFormat::Plain | OutputFormat::Json => None,
    }
}
