//! Reducer test suite. A child module of `messages` so it can reach
//! `MessagesReducer`'s private state directly (and the coordinator's re-exported
//! `wire`/`state` items via `use super::*`), while pulling the shared
//! transport/`acp` reducer items in from the crate root.

use super::usage::messages_model_usage;
use super::wire::ModelUsage;
use super::*;
use crate::headless::reducer::streaming_json::StreamingJsonReducer;
use crate::headless::reducer::{McpServer, ResponseUsage, skill_names};
use serde::Serialize;
use serde_json::{Value, json};

fn tool_call_ev() -> ToolCallEvent {
    ToolCallEvent {
        tool_call_id: "t1".into(),
        title: "Bash".into(),
        tool_kind: Some("execute".into()),
        status: Some(event_model::ToolCallStatus::InProgress),
        tool_name: "bash".into(),
        is_skill: false,
        raw_input: json!({"command": "ls"}),
        raw_output: None,
        content: json!([]),
        locations: json!([]),
    }
}

fn tool_update(status: &str, raw_output: Value) -> ToolCallUpdateEvent {
    ToolCallUpdateEvent {
        tool_call_id: "t1".into(),
        status: serde_json::from_value(Value::String(status.into())).ok(),
        content: json!([]),
        raw_output,
        locations: json!([]),
    }
}

fn messages(partials: bool) -> MessagesReducer {
    let mut r = MessagesReducer::new();
    r.begin(SessionContext {
        session_id: "sess-1".into(),
        model: Some("grow-4".into()),
        cwd: "/repo".into(),
        permission_mode: Some("always-approve".into()),
        mcp_servers: vec![McpServer {
            name: "linear".into(),
            status: "connected".into(),
        }],
        include_partial_messages: partials,
        context_window: Some(256_000),
    });
    r
}

/// A skill command carries `_meta.scope` + `_meta.path`; other commands may
/// carry unrelated `_meta` keys, and a builtin carries no `_meta`. Only the
/// skill is projected into `init.skills`.
fn skill_command(name: &str) -> event_model::AvailableCommand {
    let meta = serde_json::json!({"scope": "user", "path": "/skills/foo.md"})
        .as_object()
        .cloned();
    event_model::AvailableCommand::new(name.to_string(), "a skill".to_string()).meta(meta)
}

fn other_meta_command(name: &str) -> event_model::AvailableCommand {
    let meta = serde_json::json!({"grow/commandSource": "host"})
        .as_object()
        .cloned();
    event_model::AvailableCommand::new(name.to_string(), "a host command".to_string()).meta(meta)
}

fn builtin_command(name: &str) -> event_model::AvailableCommand {
    event_model::AvailableCommand::new(name.to_string(), "a builtin".to_string())
}

fn stream_delta(out: &[Value]) -> &Value {
    out.iter()
        .find(|m| m["type"] == "stream_event" && m["event"]["type"] == "content_block_delta")
        .expect("a content_block_delta stream_event")
}

/// A small `TurnEnd` for a clean end-of-turn flush at `sess-1`.
fn end_turn() -> TurnEnd<'static> {
    TurnEnd {
        stop_reason: "end_turn",
        session_id: "sess-1",
        request_id: "req-1",
        usage: None,
        structured_output: None,
        result_text: "",
        duration_ms: 0,
    }
}

/// A `ResponseStarted` with the given id/model and input tokens; cache buckets zero.
fn response_started(id: &str, model: Option<&str>, input_tokens: u64) -> StreamEvent {
    StreamEvent::ResponseStarted {
        message_id: Some(id.into()),
        model: model.map(str::to_string),
        input_tokens,
        cache_read_input_tokens: Some(0),
        cache_creation_input_tokens: Some(0),
    }
}

/// A `ResponseCompleted` carrying only an id and stop reason (no usage/signature/stop sequence).
fn response_completed(id: &str, stop_reason: &str) -> StreamEvent {
    StreamEvent::ResponseCompleted {
        message_id: Some(id.into()),
        stop_reason: Some(stop_reason.into()),
        usage: None,
        signature: None,
        stop_sequence: None,
    }
}

/// A `TurnEnd` at `sess-1`/`req-1` with no usage/structured output and zero duration.
fn turn_end(stop_reason: &'static str, result_text: &'static str) -> TurnEnd<'static> {
    TurnEnd {
        stop_reason,
        session_id: "sess-1",
        request_id: "req-1",
        usage: None,
        structured_output: None,
        result_text,
        duration_ms: 0,
    }
}

mod streaming_json_reducer;
mod content;
mod init;
mod partial;
mod result_usage;
mod tool_calls;
