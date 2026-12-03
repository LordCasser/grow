//! The `streaming-json` reducer: native ACP session updates, one JSON object
//! per line. Owns its own wire line shapes ([`StreamingJsonLine`] et al.).

use serde::Serialize;
use serde_json::Value;

use crate::headless::attach_result_usage;

use super::{
    AutoCompactCancelReason, Lifecycle, Reducer, ResponseUsage, StreamEvent, TurnEnd,
    attach_structured_output, to_line, tool_call_status_wire,
};

/// `streaming-json` per-response `usage` line (camelCase keys).
#[derive(Serialize)]
struct StreamingJsonUsageLine {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "messageId", skip_serializing_if = "Option::is_none")]
    message_id: Option<String>,
    #[serde(rename = "stopReason", skip_serializing_if = "Option::is_none")]
    stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<ResponseUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature: Option<String>,
}

/// `streaming-json` line shapes: an Grow `type`-tagged envelope derived from ACP updates.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StreamingJsonLine {
    Text {
        data: String,
    },
    Thought {
        data: String,
    },
    ToolCall {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        title: String,
        kind: Option<String>,
        status: Option<String>,
        #[serde(rename = "toolName")]
        tool_name: String,
        #[serde(rename = "rawInput")]
        raw_input: Value,
        #[serde(rename = "rawOutput", skip_serializing_if = "Option::is_none")]
        raw_output: Option<Value>,
        content: Value,
        locations: Value,
    },
    ToolCallUpdate {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        status: Option<String>,
        content: Value,
        #[serde(rename = "rawOutput")]
        raw_output: Value,
        locations: Value,
    },
    Plan {
        entries: Value,
    },
    AvailableCommands {
        tools: Vec<String>,
        commands: Vec<String>,
    },
    #[cfg(test)]
    MaxTurnsReached,
    Error {
        message: String,
    },
    AutoCompactStarted {
        percentage: u8,
    },
    AutoCompactCompleted {
        async_compact: bool,
    },
    AutoCompactFailed {
        error: String,
    },
    AutoCompactCancelled {
        reason: AutoCompactCancelReason,
    },
    ImageCompressed {
        message: String,
    },
}

/// `streaming-json` terminal `end` line (spend fields merged in by the caller).
#[derive(Serialize)]
struct StreamingJsonEndLine<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "stopReason")]
    stop_reason: &'a str,
    #[serde(rename = "sessionId")]
    session_id: &'a str,
    #[serde(rename = "requestId")]
    request_id: &'a str,
}

/// `streaming-json`: native ACP session updates, one object per line.
pub(crate) struct StreamingJsonReducer;

impl Reducer for StreamingJsonReducer {
    fn reduce(&mut self, event: StreamEvent) -> Vec<Value> {
        let line = match event {
            StreamEvent::AgentMessage(data) => StreamingJsonLine::Text { data },
            StreamEvent::AgentThought(data) => StreamingJsonLine::Thought { data },
            StreamEvent::ToolCall(tc) => StreamingJsonLine::ToolCall {
                tool_call_id: tc.tool_call_id,
                title: tc.title,
                kind: tc.tool_kind,
                status: tc.status.and_then(tool_call_status_wire),
                tool_name: tc.tool_name,
                raw_input: tc.raw_input,
                raw_output: tc.raw_output,
                content: tc.content,
                locations: tc.locations,
            },
            StreamEvent::ToolCallUpdate(u) => StreamingJsonLine::ToolCallUpdate {
                tool_call_id: u.tool_call_id,
                status: u.status.and_then(tool_call_status_wire),
                content: u.content,
                raw_output: u.raw_output,
                locations: u.locations,
            },
            StreamEvent::Plan(entries) => StreamingJsonLine::Plan { entries },
            StreamEvent::AvailableCommands {
                tools,
                commands,
                skills: _,
            } => StreamingJsonLine::AvailableCommands { tools, commands },
            StreamEvent::Lifecycle(l) => return vec![to_line(&acp_lifecycle_line(l))],
            // These events feed only the Messages reducer's partial framing.
            StreamEvent::ResponseStarted { .. } | StreamEvent::ReasoningCompleted { .. } => {
                return vec![];
            }
            StreamEvent::ResponseCompleted {
                message_id,
                stop_reason,
                usage,
                signature,
                stop_sequence: _,
            } => {
                return vec![to_line(&StreamingJsonUsageLine {
                    kind: "usage",
                    message_id,
                    stop_reason,
                    usage,
                    signature,
                })];
            }
        };
        vec![to_line(&line)]
    }

    #[cfg(test)]
    fn max_turns(&mut self) -> Vec<Value> {
        vec![to_line(&StreamingJsonLine::MaxTurnsReached)]
    }

    fn finish(&mut self, end: &TurnEnd<'_>) -> Vec<Value> {
        let mut line = to_line(&StreamingJsonEndLine {
            kind: "end",
            stop_reason: end.stop_reason,
            session_id: end.session_id,
            request_id: end.request_id,
        });
        if let Some(usage) = end.usage {
            attach_result_usage(&mut line, usage);
        }
        attach_structured_output(&mut line, end.structured_output.clone());
        vec![line]
    }

    fn error(
        &mut self,
        message: &str,
        usage: Option<&Value>,
        _duration_ms: u64,
        _stop_reason: Option<&str>,
    ) -> Vec<Value> {
        let mut line = to_line(&StreamingJsonLine::Error {
            message: message.to_string(),
        });
        if let Some(usage) = usage {
            attach_result_usage(&mut line, usage);
        }
        vec![line]
    }
}

fn acp_lifecycle_line(l: Lifecycle) -> StreamingJsonLine {
    match l {
        Lifecycle::CompactStarted { percentage } => StreamingJsonLine::AutoCompactStarted { percentage },
        Lifecycle::CompactCompleted { async_compact, .. } => {
            StreamingJsonLine::AutoCompactCompleted { async_compact }
        }
        Lifecycle::CompactFailed { error } => StreamingJsonLine::AutoCompactFailed { error },
        Lifecycle::CompactCancelled(reason) => StreamingJsonLine::AutoCompactCancelled { reason },
        Lifecycle::ImageCompressed { message } => StreamingJsonLine::ImageCompressed { message },
    }
}
