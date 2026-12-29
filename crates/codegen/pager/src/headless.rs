//! Headless single-turn mode (`grow -p "prompt"`).
//!
//! Runs `grow-runtime` in-process via [`RuntimeController`], drives session
//! open/resume/fork and prompt submission, resolves interactive prompts
//! non-interactively so headless never blocks, streams output to stdout, and
//! shuts down cleanly on completion or cancellation.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use grow_runtime::events::{MainTurnReconcileState, RuntimeEventReceiver, RuntimeRecvError};
use grow_runtime::types::PromptUsage;
use grow_runtime::{
    HistoryPageQuery, InteractionPrompt, InteractionResolution, NewSessionParams, PermissionMode,
    ReasoningEffort, RuntimeConfig, RuntimeController, RuntimeEvent, ToolCallLifecycle,
    TranscriptMessage,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::headless::reducer::{
    Lifecycle, McpServer, Reducer, SessionContext, StreamEvent, ToolCallEvent, ToolCallUpdateEvent,
    TurnEnd, reducer_for, tool_kind_wire,
};
use crate::event_model;

mod cli;
mod reducer;

pub use cli::{
    HeadlessPrompt, OutputFormat, ResolvedAgent, parse_json_schema, parse_permission_rules_lenient,
    resolve_agent_arg,
};
use cli::parse_permission_rules_strict;

const TICKS_PER_USD: f64 = 10_000_000_000.0;

#[derive(Debug, Clone)]
pub struct HeadlessOptions {
    pub session_id: Option<String>,
    pub resume: Option<String>,
    /// Resume was pinned pre-sandbox; materialization must not re-run title selection.
    pub resume_title_pinned: bool,
    pub cwd: Option<PathBuf>,
    pub permission_mode: PermissionMode,
    /// Explicit CLI `--permission-mode` override. `None` preserves a resumed session's saved mode.
    pub permission_mode_override: Option<PermissionMode>,
    pub trust: bool,
    pub output_format: OutputFormat,
    /// Emit `stream_event` deltas for `streaming-messages-json`.
    pub include_partial_messages: bool,
    pub json_schema: Option<Value>,
    pub model: Option<String>,
    pub rules: Option<String>,
    pub continue_last_session: bool,
    /// Fork on resume/continue (`--fork-session`).
    pub fork_session: bool,
    pub worktree: Option<String>,
    pub restore_code: bool,
    pub agent: Option<String>,
    pub agents_json: Option<String>,
    pub cli_tools: Option<String>,
    pub cli_disallowed_tools: Option<String>,
    pub allow_rules: Vec<String>,
    pub deny_rules: Vec<String>,
    pub max_turns: Option<u32>,
    /// Effort token (`--reasoning-effort`).
    pub reasoning_effort: Option<String>,
    /// Wait for background tasks to finish before exiting (default true).
    pub wait_for_background: bool,
    /// Max time to wait for background quiescence after the first turn ends.
    pub background_wait_timeout: Duration,
}

impl Default for HeadlessOptions {
    fn default() -> Self {
        Self {
            session_id: None,
            resume: None,
            resume_title_pinned: false,
            cwd: None,
            permission_mode: PermissionMode::Ask,
            permission_mode_override: None,
            trust: false,
            output_format: OutputFormat::Plain,
            include_partial_messages: false,
            json_schema: None,
            model: None,
            rules: None,
            continue_last_session: false,
            fork_session: false,
            worktree: None,
            restore_code: false,
            agent: None,
            agents_json: None,
            cli_tools: None,
            cli_disallowed_tools: None,
            allow_rules: Vec::new(),
            deny_rules: Vec::new(),
            max_turns: None,
            reasoning_effort: None,
            wait_for_background: true,
            background_wait_timeout: Duration::from_secs(300),
        }
    }
}

struct HeadlessEmitter {
    format: OutputFormat,
    parse_structured_output: bool,
    text_buffer: String,
    thought_buffer: String,
    /// Cumulative text already written/reduced to the streaming sink (used for prefix-safe
    /// backfill if streaming deltas are lagged or dropped across watch reconnects).
    emitted_text: String,
    /// Cumulative reasoning already emitted to streaming reducers.
    emitted_thought: String,
    active_attempt: Option<(String, u32)>,
    attempt_text_start: usize,
    attempt_thought_start: usize,
    /// Schema-validated output read from `TurnCompleted.structured_output`.
    structured_output: Option<Result<Value, String>>,
    usage: Option<Value>,
    /// Reducer for the streaming formats; `None` for `plain`/`json`.
    reducer: Option<Box<dyn Reducer>>,
    /// Set when the prompt is sent; the terminal `result.duration_ms` wall-clock.
    prompt_started: Option<Instant>,
    out: Box<dyn std::io::Write + Send>,
    /// Latched once stdout is unwritable so later writes are dropped instead of panicking.
    output_closed: bool,
    /// First hard stdout IO error (not a broken pipe), surfaced so the process exits non-zero.
    write_error: Option<std::io::Error>,
}

impl HeadlessEmitter {
    fn new(format: OutputFormat, parse_structured_output: bool) -> Self {
        Self::with_writer(format, parse_structured_output, Box::new(std::io::stdout()))
    }

    fn with_writer(
        format: OutputFormat,
        parse_structured_output: bool,
        out: Box<dyn std::io::Write + Send>,
    ) -> Self {
        Self {
            format,
            parse_structured_output,
            text_buffer: String::new(),
            thought_buffer: String::new(),
            emitted_text: String::new(),
            emitted_thought: String::new(),
            active_attempt: None,
            attempt_text_start: 0,
            attempt_thought_start: 0,
            structured_output: None,
            usage: None,
            reducer: reducer_for(format),
            prompt_started: None,
            out,
            output_closed: false,
            write_error: None,
        }
    }

    /// Checked write to stdout: broken pipe latches a clean stop, any other error is latched and returned.
    fn write_out(&mut self, bytes: &[u8], flush: bool) -> std::io::Result<()> {
        if self.output_closed {
            return Ok(());
        }
        let result = self
            .out
            .write_all(bytes)
            .and_then(|()| if flush { self.out.flush() } else { Ok(()) });
        self.record_write_result(result)
    }

    /// Fold a write result into the latches: broken pipe is a clean stop, any other error is surfaced.
    fn record_write_result(&mut self, result: std::io::Result<()>) -> std::io::Result<()> {
        let Err(e) = result else {
            return Ok(());
        };
        self.output_closed = true;
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            tracing::debug!("headless: stdout closed (broken pipe); halting output");
            return Ok(());
        }
        tracing::error!(error = %e, "headless: stdout write failed; halting output");
        if self.write_error.is_none() {
            self.write_error = Some(std::io::Error::new(e.kind(), e.to_string()));
        }
        Err(e)
    }

    /// Take the latched hard stdout error, if any.
    fn take_output_error(&mut self) -> Option<std::io::Error> {
        self.write_error.take()
    }

    /// Emit one compact NDJSON wire line plus newline.
    fn emit_line(&mut self, line: &Value) {
        let mut buf = line.to_string();
        buf.push('\n');
        let _ = self.write_out(buf.as_bytes(), false);
    }

    /// Mark the wall-clock start of the run for `result.duration_ms`.
    fn mark_prompt_started(&mut self) {
        self.prompt_started = Some(Instant::now());
    }

    fn duration_ms(&self) -> u64 {
        self.prompt_started
            .map_or(0, |t| t.elapsed().as_millis() as u64)
    }

    /// Emit the reducer preamble once the session context is known.
    fn begin_session(&mut self, ctx: SessionContext) {
        let Some(reducer) = self.reducer.as_mut() else {
            return;
        };
        let lines = reducer.begin(ctx);
        self.emit_lines(lines);
    }

    /// Emit a batch of NDJSON wire lines produced by the reducer.
    fn emit_lines(&mut self, lines: Vec<Value>) {
        for line in lines {
            self.emit_line(&line);
        }
    }

    /// Render a lifecycle notification for the active format.
    fn on_lifecycle(&mut self, event: Lifecycle) {
        match self.format {
            OutputFormat::Plain => {
                eprintln!("{}", event.plain_message());
            }
            OutputFormat::Json => {}
            OutputFormat::StreamingJson | OutputFormat::StreamingMessagesJson => {
                self.reduce_and_emit(StreamEvent::Lifecycle(event));
            }
        }
    }

    /// Fold one event through the reducer and emit its lines; a no-op for `plain`/`json`.
    fn reduce_and_emit(&mut self, event: StreamEvent) {
        let Some(reducer) = self.reducer.as_mut() else {
            return;
        };
        let lines = reducer.reduce(event);
        self.emit_lines(lines);
    }

    /// Schema output for a terminal line: `Ok`, `Err`, or `None` when not requested.
    fn resolved_structured_output(&self) -> Option<Result<Value, String>> {
        if !self.parse_structured_output {
            return None;
        }
        Some(
            self.structured_output
                .clone()
                .unwrap_or_else(|| Err("model did not produce structured output".to_string())),
        )
    }

    /// Read structured output (or its error) from a `_meta` map.
    #[allow(dead_code)]
    fn set_structured_output_from_meta(&mut self, meta: Option<&event_model::Meta>) {
        if !self.parse_structured_output {
            return;
        }
        let Some(meta) = meta else { return };
        if let Some(err) = meta.get("structuredOutputError").and_then(|v| v.as_str()) {
            self.structured_output = Some(Err(err.to_string()));
        } else if let Some(value) = meta.get("structuredOutput") {
            self.structured_output = Some(Ok(value.clone()));
        }
    }

    fn note_attempt_boundary(&mut self, request_ref: Option<&str>, attempt: Option<u32>) {
        let Some((req, att)) = request_ref.filter(|s| !s.is_empty()).zip(attempt) else {
            return;
        };
        if self
            .active_attempt
            .as_ref()
            .is_none_or(|(r, a)| r != req || *a != att)
        {
            self.attempt_text_start = self.text_buffer.len();
            self.attempt_thought_start = self.thought_buffer.len();
            self.active_attempt = Some((req.to_owned(), att));
        }
    }

    fn discard_failed_attempt_buffers(&mut self, request_ref: &str, failed_attempt: u32) {
        if self
            .active_attempt
            .as_ref()
            .is_some_and(|(r, a)| r == request_ref && *a == failed_attempt)
        {
            self.text_buffer.truncate(self.attempt_text_start);
            self.thought_buffer.truncate(self.attempt_thought_start);
            self.active_attempt = None;
        }
    }

    fn on_text_chunk(&mut self, text: &str) {
        match self.format {
            OutputFormat::Plain => {
                self.emitted_text.push_str(text);
                let _ = self.write_out(text.as_bytes(), true);
            }
            OutputFormat::Json => {
                self.text_buffer.push_str(text);
            }
            OutputFormat::StreamingMessagesJson => {
                self.emitted_text.push_str(text);
                self.text_buffer.push_str(text);
                self.reduce_and_emit(StreamEvent::AgentMessage(text.to_string()));
            }
            OutputFormat::StreamingJson => {
                self.emitted_text.push_str(text);
                self.reduce_and_emit(StreamEvent::AgentMessage(text.to_string()));
            }
        }
    }

    fn on_thought_chunk(&mut self, text: &str) {
        match self.format {
            OutputFormat::Plain => {}
            OutputFormat::Json => {
                self.thought_buffer.push_str(text);
            }
            OutputFormat::StreamingJson | OutputFormat::StreamingMessagesJson => {
                self.emitted_thought.push_str(text);
                self.reduce_and_emit(StreamEvent::AgentThought(text.to_string()));
            }
        }
    }

    /// Reconcile buffered/streamed output against authoritative persisted assistant messages
    /// after receiver delta lag or Solaris `WatchStream` `slow-observer` recovery without
    /// duplicating already-emitted prefixes or breaking JSON/NDJSON schemas.
    fn reconcile_persisted_messages(
        &mut self,
        seen_tool_calls: &mut HashSet<String>,
        messages: &[TranscriptMessage],
    ) {
        if messages.is_empty() {
            return;
        }
        let mut full_thought = String::new();
        let mut full_text = String::new();
        for msg in messages {
            if let Some(ref reasoning) = msg.reasoning
                && !reasoning.is_empty()
            {
                full_thought.push_str(reasoning);
            }
            if !msg.text.is_empty() {
                full_text.push_str(&msg.text);
            }
        }

        if matches!(
            self.format,
            OutputFormat::StreamingJson | OutputFormat::StreamingMessagesJson
        ) {
            for msg in messages {
                for tc in &msg.tool_calls {
                    if !seen_tool_calls.contains(&tc.call_id) {
                        let status = if tc.is_error {
                            ToolCallLifecycle::Failed
                        } else {
                            ToolCallLifecycle::Completed
                        };
                        for stream_ev in map_tool_lifecycle_events(
                            seen_tool_calls,
                            &tc.call_id,
                            &tc.name,
                            status,
                            Some(tc.arguments.clone()),
                            tc.result_text.clone(),
                            tc.is_error,
                        ) {
                            self.reduce_and_emit(stream_ev);
                        }
                    }
                }
            }
        }

        match self.format {
            OutputFormat::Json => {
                if !full_thought.is_empty() {
                    self.thought_buffer = full_thought;
                }
                if !full_text.is_empty() {
                    self.text_buffer = full_text;
                }
            }
            OutputFormat::Plain => {
                if self.emitted_text.is_empty() {
                    if !full_text.is_empty() {
                        self.on_text_chunk(&full_text);
                    }
                } else if let Some(suffix) = full_text.strip_prefix(&self.emitted_text)
                    && !suffix.is_empty()
                {
                    self.on_text_chunk(suffix);
                }
            }
            OutputFormat::StreamingJson | OutputFormat::StreamingMessagesJson => {
                if self.emitted_thought.is_empty() {
                    if !full_thought.is_empty() {
                        self.on_thought_chunk(&full_thought);
                    }
                } else if let Some(suffix) = full_thought.strip_prefix(&self.emitted_thought)
                    && !suffix.is_empty()
                {
                    self.on_thought_chunk(suffix);
                }

                if self.emitted_text.is_empty() {
                    if !full_text.is_empty() {
                        self.on_text_chunk(&full_text);
                    }
                } else if let Some(suffix) = full_text.strip_prefix(&self.emitted_text) {
                    if !suffix.is_empty() {
                        self.on_text_chunk(suffix);
                    }
                } else if self.format == OutputFormat::StreamingMessagesJson
                    && !full_text.is_empty()
                {
                    self.text_buffer = full_text;
                }
            }
        }
    }

    fn attach_structured_output(&self, target: &mut Value) {
        if !self.parse_structured_output {
            return;
        }
        let result = self
            .structured_output
            .clone()
            .unwrap_or_else(|| Err("model did not produce structured output".to_string()));
        crate::headless::reducer::attach_structured_output(target, Some(result));
    }

    /// Final object for `--output-format json`, including spend fields when present.
    fn build_json_result(
        &self,
        stop_reason: &str,
        session_id: &str,
        request_id: &str,
    ) -> Value {
        let mut result = json!({
            "text": self.text_buffer,
            "stopReason": stop_reason,
            "sessionId": session_id,
            "requestId": request_id
        });
        if !self.thought_buffer.is_empty() {
            result["thought"] = Value::String(self.thought_buffer.clone());
        }
        if let Some(usage) = &self.usage {
            attach_result_usage(&mut result, usage);
        }
        self.attach_structured_output(&mut result);
        result
    }

    fn on_end(&mut self, stop_reason: &str, session_id: &str, request_id: &str) {
        match self.format {
            OutputFormat::Plain => {
                let _ = self.write_out(b"\n", false);
            }
            OutputFormat::Json => {
                let result = self.build_json_result(stop_reason, session_id, request_id);
                let mut rendered =
                    serde_json::to_string_pretty(&result).unwrap_or_else(|_| result.to_string());
                rendered.push('\n');
                let _ = self.write_out(rendered.as_bytes(), false);
            }
            OutputFormat::StreamingJson | OutputFormat::StreamingMessagesJson => {
                let usage = self.usage.clone();
                let structured_output = self.resolved_structured_output();
                let result_text = self.text_buffer.clone();
                let duration_ms = self.duration_ms();
                let lines = self.reducer.as_mut().map(|reducer| {
                    let end = TurnEnd {
                        stop_reason,
                        session_id,
                        request_id,
                        usage: usage.as_ref(),
                        structured_output,
                        result_text: result_text.as_str(),
                        duration_ms,
                    };
                    reducer.finish(&end)
                });
                if let Some(lines) = lines {
                    self.emit_lines(lines);
                }
            }
        }
    }

    /// Emit the terminal error; `stop_reason_override` stamps a typed Messages stop reason.
    fn on_error(&mut self, message: &str, stop_reason_override: Option<&str>) {
        match self.format {
            OutputFormat::Plain => eprintln!("{message}"),
            OutputFormat::Json => {
                let mut err = json!({"type": "error", "message": message});
                if let Some(usage) = &self.usage {
                    attach_result_usage(&mut err, usage);
                }
                self.emit_line(&err);
            }
            OutputFormat::StreamingJson | OutputFormat::StreamingMessagesJson => {
                let usage = self.usage.clone();
                let duration_ms = self.duration_ms();
                let lines = self.reducer.as_mut().map(|reducer| {
                    reducer.error(message, usage.as_ref(), duration_ms, stop_reason_override)
                });
                if let Some(lines) = lines {
                    self.emit_lines(lines);
                }
            }
        }
    }
}

/// Fail-closed projection of [`PromptUsage`] onto headless JSON / streaming-messages result objects.
pub(crate) fn attach_result_usage(result: &mut Value, usage: &Value) {
    if !usage.is_object() {
        result["usage_is_incomplete"] = Value::Bool(true);
        return;
    }
    let Ok(parsed) = serde_json::from_value::<PromptUsage>(usage.clone()) else {
        result["usage_is_incomplete"] = Value::Bool(true);
        return;
    };

    if parsed.num_turns > 0 {
        result["num_turns"] = json!(parsed.num_turns);
    }
    if parsed.usage_is_incomplete {
        result["usage_is_incomplete"] = Value::Bool(true);
    }
    if parsed.totals.cost_is_partial {
        result["cost_is_partial"] = Value::Bool(true);
    }
    if !parsed.usage_is_incomplete
        && !parsed.totals.cost_is_partial
        && let Some(ticks) = parsed.totals.cost_usd_ticks
    {
        let usd = (ticks as f64) / TICKS_PER_USD;
        if usd.is_finite() {
            result["total_cost_usd"] = json!(usd);
        }
    }

    let t = &parsed.totals;
    let buckets_known = t.cache_read_unknown_calls == 0 && t.cache_write_unknown_calls == 0;
    let uncached_input = buckets_known.then(|| {
        t.input_tokens
            .saturating_sub(t.cached_read_tokens.saturating_add(t.cache_creation_tokens))
    });
    let cache_read = (t.cache_read_unknown_calls == 0).then_some(t.cached_read_tokens);
    let cache_creation = (t.cache_write_unknown_calls == 0).then_some(t.cache_creation_tokens);

    result["usage"] = json!({
        "input_tokens": uncached_input,
        "full_input_tokens": t.input_tokens,
        "output_tokens": t.output_tokens,
        "cache_read_input_tokens": cache_read,
        "cache_creation_input_tokens": cache_creation,
        "cache_read_known_input_tokens": t.cache_read_known_input_tokens,
        "cache_read_unknown_calls": t.cache_read_unknown_calls,
        "cache_write_unknown_calls": t.cache_write_unknown_calls,
    });

    if !parsed.model_usage.is_empty() {
        let mut models = serde_json::Map::with_capacity(parsed.model_usage.len());
        for (model_name, row) in &parsed.model_usage {
            let row_buckets_known =
                row.cache_read_unknown_calls == 0 && row.cache_write_unknown_calls == 0;
            let row_uncached_input = row_buckets_known.then(|| {
                row.input_tokens
                    .saturating_sub(row.cached_read_tokens.saturating_add(row.cache_creation_tokens))
            });
            let mut entry = serde_json::Map::new();
            entry.insert("inputTokens".into(), json!(row_uncached_input));
            entry.insert("fullInputTokens".into(), json!(row.input_tokens));
            entry.insert("outputTokens".into(), json!(row.output_tokens));
            entry.insert("cacheReadInputTokens".into(), json!(row.cached_read_tokens));
            entry.insert(
                "cacheCreationInputTokens".into(),
                json!(row.cache_creation_tokens),
            );
            entry.insert(
                "cacheReadKnownInputTokens".into(),
                json!(row.cache_read_known_input_tokens),
            );
            entry.insert(
                "cacheReadUnknownCalls".into(),
                json!(row.cache_read_unknown_calls),
            );
            entry.insert(
                "cacheWriteUnknownCalls".into(),
                json!(row.cache_write_unknown_calls),
            );
            if !parsed.usage_is_incomplete
                && !row.cost_is_partial
                && let Some(ticks) = row.cost_usd_ticks
            {
                let usd = (ticks as f64) / TICKS_PER_USD;
                if usd.is_finite() {
                    entry.insert("costUSD".into(), json!(usd));
                }
            }
            models.insert(model_name.clone(), Value::Object(entry));
        }
        result["modelUsage"] = Value::Object(models);
    }
}

fn infer_tool_kind(tool_name: &str) -> event_model::ToolKind {
    let normalized = tool_name.strip_prefix("Grow:").unwrap_or(tool_name);
    match normalized {
        "read_file" => event_model::ToolKind::Read,
        "write_file" | "search_replace" | "edit_file" | "apply_patch" => event_model::ToolKind::Edit,
        "grep" | "list_dir" | "glob" | "lsp" => event_model::ToolKind::Search,
        "bash" | "run_terminal_command" => event_model::ToolKind::Execute,
        "web_fetch" | "web_search" => event_model::ToolKind::Fetch,
        "switch_mode" => event_model::ToolKind::SwitchMode,
        _ => event_model::ToolKind::Other,
    }
}

fn headless_startup_intent(
    opts: &HeadlessOptions,
) -> std::result::Result<
    crate::app::session_startup::SessionStartupIntent,
    crate::app::session_startup::StartupFlagError,
> {
    use crate::app::session_startup::{SessionStartupFlags, session_startup_intent_from_flags};
    let has_resume_id = opts.resume.as_deref().filter(|s| !s.is_empty());
    let resume_most_recent = opts.resume.as_deref() == Some("");
    session_startup_intent_from_flags(SessionStartupFlags {
        session_id: opts.session_id.as_deref(),
        resume_session_id: has_resume_id,
        resume_most_recent,
        continue_last_session: opts.continue_last_session,
        fork_session: opts.fork_session,
        has_worktree: opts.worktree.is_some(),
    })
}

fn headless_materialize_ctx(opts: &HeadlessOptions) -> crate::app::session_startup::MaterializeCtx {
    use crate::app::session_startup::{MaterializeCtx, TitleResolution};
    MaterializeCtx {
        title_resolution: if opts.resume_title_pinned {
            TitleResolution::PinnedPreSandbox
        } else {
            TitleResolution::Allowed
        },
    }
}

fn interaction_resolution_for_headless(
    prompt: &InteractionPrompt,
    permission_mode: PermissionMode,
) -> (&str, InteractionResolution) {
    match prompt {
        InteractionPrompt::ToolApproval {
            interaction_id,
            conversation_id,
            non_bypassable,
            ..
        } => {
            let approved = conversation_id == "main"
                && permission_mode == PermissionMode::AlwaysApprove
                && !non_bypassable;
            (
                interaction_id.as_str(),
                InteractionResolution::ToolApproval {
                    approved,
                    remember_rule: None,
                    switch_mode: None,
                    feedback: (!approved).then(|| {
                        if *non_bypassable {
                            "Tool call requires interactive approval and cannot be auto-approved in headless mode".to_owned()
                        } else if conversation_id != "main" {
                            "Subagent tool approval denied in non-interactive headless mode".to_owned()
                        } else {
                            "Tool approval denied in non-interactive headless mode".to_owned()
                        }
                    }),
                },
            )
        }
        InteractionPrompt::AskUser { interaction_id, .. } => (
            interaction_id.as_str(),
            InteractionResolution::AskUser {
                answer: json!({}),
            },
        ),
        InteractionPrompt::PlanApproval {
            interaction_id,
            submission_id,
            ..
        } => {
            let approved = permission_mode == PermissionMode::AlwaysApprove;
            (
                interaction_id.as_str(),
                InteractionResolution::PlanApproval {
                    outcome: if approved {
                        grow_runtime::PlanApprovalOutcome::Approved
                    } else {
                        grow_runtime::PlanApprovalOutcome::Cancelled
                    },
                    feedback: (!approved).then(|| {
                        "Plan approval unavailable in non-interactive headless mode".to_owned()
                    }),
                    submission_id: Some(*submission_id),
                    decision_id: None,
                },
            )
        }
    }
}

fn map_tool_lifecycle_events(
    seen_tool_calls: &mut HashSet<String>,
    call_id: &str,
    tool_name: &str,
    status: ToolCallLifecycle,
    raw_input: Option<Value>,
    output_text: Option<String>,
    is_error: bool,
) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    let proto_status = match status {
        ToolCallLifecycle::Queued | ToolCallLifecycle::AwaitingApproval => {
            event_model::ToolCallStatus::Pending
        }
        ToolCallLifecycle::Running | ToolCallLifecycle::Backgrounded => {
            event_model::ToolCallStatus::InProgress
        }
        ToolCallLifecycle::Completed if !is_error => event_model::ToolCallStatus::Completed,
        ToolCallLifecycle::Completed | ToolCallLifecycle::Failed | ToolCallLifecycle::Cancelled => {
            event_model::ToolCallStatus::Failed
        }
    };
    let is_terminal = matches!(
        status,
        ToolCallLifecycle::Completed | ToolCallLifecycle::Failed | ToolCallLifecycle::Cancelled
    );

    if seen_tool_calls.insert(call_id.to_owned()) {
        let kind = infer_tool_kind(tool_name);
        let initial_status = if is_terminal {
            event_model::ToolCallStatus::InProgress
        } else {
            proto_status
        };
        events.push(StreamEvent::ToolCall(ToolCallEvent {
            tool_call_id: call_id.to_owned(),
            title: tool_name.to_owned(),
            tool_kind: tool_kind_wire(kind),
            status: Some(initial_status),
            tool_name: tool_name.to_owned(),
            is_skill: tool_name == "load_skill",
            raw_input: raw_input.unwrap_or_else(|| json!({})),
            raw_output: None,
            content: json!([]),
            locations: json!([]),
        }));
    }

    if is_terminal
        || matches!(
            status,
            ToolCallLifecycle::Running | ToolCallLifecycle::Backgrounded
        )
    {
        let raw_output = output_text.map(Value::String).unwrap_or(Value::Null);
        events.push(StreamEvent::ToolCallUpdate(ToolCallUpdateEvent {
            tool_call_id: call_id.to_owned(),
            status: Some(proto_status),
            content: json!([]),
            raw_output,
            locations: json!([]),
        }));
    }

    events
}

/// Compatibility entry point forwarding to [`run`] with a fresh cancellation token.
pub async fn run_single_turn(
    prompt: HeadlessPrompt,
    _verbatim: bool,
    options: HeadlessOptions,
) -> Result<()> {
    run(prompt, options, CancellationToken::new()).await
}

/// Run a headless single-turn prompt over `grow-runtime`.
pub async fn run(
    prompt: HeadlessPrompt,
    opts: HeadlessOptions,
    cancel: CancellationToken,
) -> Result<()> {
    let effective_cwd = match opts.cwd {
        None => std::env::current_dir()?,
        Some(ref p) => dunce::canonicalize(p)?,
    };

    let mut emitter = HeadlessEmitter::new(opts.output_format, opts.json_schema.is_some());

    if opts.include_partial_messages && opts.output_format != OutputFormat::StreamingMessagesJson {
        eprintln!(
            "warning: --include-partial-messages only affects --output-format streaming-messages-json; ignoring it"
        );
    }

    let intent = match headless_startup_intent(&opts) {
        Ok(intent) => intent,
        Err(e) => {
            let msg = e.to_string();
            emitter.on_error(&msg, None);
            anyhow::bail!("{msg}");
        }
    };
    let cwd_str = effective_cwd.to_string_lossy().into_owned();
    let materialized = match crate::app::session_startup::materialize_startup_for_cwd(
        headless_materialize_ctx(&opts),
        intent,
        &cwd_str,
    )
    .await
    {
        Ok(materialized) => materialized,
        Err(e) => {
            let msg = e.to_string();
            emitter.on_error(&msg, None);
            anyhow::bail!("{msg}");
        }
    };

    if opts.trust {
        grow_runtime::config::grant_folder_trust(&effective_cwd);
    }

    let mut runtime_cfg = match RuntimeConfig::load(Some(&effective_cwd)) {
        Ok(cfg) => cfg,
        Err(e) => {
            let msg = format!("Failed to load config: {e}");
            emitter.on_error(&msg, None);
            anyhow::bail!("{msg}");
        }
    };

    let cli_rules = match parse_permission_rules_strict(&opts.allow_rules, &opts.deny_rules) {
        Ok(rules) => rules,
        Err(e) => {
            let msg = e.to_string();
            emitter.on_error(&msg, None);
            return Err(e);
        }
    };
    runtime_cfg.permission_rules.allow.extend(cli_rules.allow);
    runtime_cfg.permission_rules.deny.extend(cli_rules.deny);
    runtime_cfg.permission_mode = opts.permission_mode;

    let effort_override: Option<ReasoningEffort> = match opts.reasoning_effort.as_deref() {
        None => None,
        Some(token) => match grow_runtime::config::parse_reasoning_effort(token) {
            Some(eff) => Some(eff),
            None => {
                let msg = format!("--reasoning-effort: unknown effort level '{token}'");
                emitter.on_error(&msg, None);
                anyhow::bail!("{msg}");
            }
        },
    };

    let mcp_servers: Vec<McpServer> = runtime_cfg
        .mcp_servers
        .iter()
        .filter(|(_, cfg)| cfg.enabled)
        .map(|(name, _)| McpServer {
            name: name.clone(),
            status: "connected".to_owned(),
        })
        .collect();

    let controller = RuntimeController::new(effective_cwd.clone(), None, runtime_cfg, None);
    let mut rx = controller.subscribe();

    let cli_tools_parsed = opts
        .cli_tools
        .as_deref()
        .map(grow_runtime::presets::parse_cli_tool_list);
    let cli_disallowed_parsed = opts
        .cli_disallowed_tools
        .as_deref()
        .map(grow_runtime::presets::parse_cli_tool_list);

    let worktree_label = opts
        .worktree
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    use crate::app::session_startup::MaterializedStartup;
    let opened_snap = match materialized {
        MaterializedStartup::NewAuto | MaterializedStartup::NewWithId { .. } => {
            let new_session_id = match materialized {
                MaterializedStartup::NewWithId { session_id } => Some(session_id),
                _ => None,
            };
            controller
                .new_session(NewSessionParams {
                    session_id: new_session_id,
                    cwd: Some(effective_cwd.clone()),
                    model_override: opts.model.clone(),
                    effort_override,
                    permission_mode: Some(opts.permission_mode),
                    output_schema: opts.json_schema.clone(),
                    create_worktree: opts.worktree.is_some(),
                    worktree_label,
                    agent_override: opts.agent.clone(),
                    cli_agents_json: opts.agents_json.clone(),
                    cli_tools: cli_tools_parsed,
                    cli_disallowed_tools: cli_disallowed_parsed,
                    extra_rules: opts.rules.clone(),
                    max_turns: opts.max_turns,
                    is_non_interactive: true,
                    ..Default::default()
                })
                .await
        }
        MaterializedStartup::Resume { .. } | MaterializedStartup::Fork { .. } => {
            let res = match materialized {
                MaterializedStartup::Fork {
                    parent_session_id,
                    new_session_id,
                    ..
                } => {
                    controller
                        .fork_session(
                            Some(&parent_session_id),
                            new_session_id.as_deref(),
                            false,
                            None,
                        )
                        .await
                }
                MaterializedStartup::Resume { session_id, .. } if opts.worktree.is_some() => {
                    controller
                        .fork_session(Some(&session_id), None, true, worktree_label)
                        .await
                }
                MaterializedStartup::Resume { session_id, .. } => {
                    controller.load_session(&session_id).await
                }
                MaterializedStartup::NewAuto | MaterializedStartup::NewWithId { .. } => {
                    unreachable!()
                }
            };
            match res {
                Ok(mut snap) => {
                    if opts.restore_code
                        && let Err(e) = controller.restore_session_code().await
                    {
                        let msg = format!("--restore-code failed: {e}");
                        emitter.on_error(&msg, None);
                        controller.shutdown().await;
                        anyhow::bail!("{msg}");
                    }
                    if let Some(explicit_mode) = opts.permission_mode_override {
                        let _ = controller.set_permission_mode(explicit_mode).await;
                    }
                    if let Some(ref agent_sel) = opts.agent {
                        if let Err(e) = controller.switch_agent(agent_sel).await {
                            let msg = format!("Couldn't select agent '{agent_sel}': {e}");
                            emitter.on_error(&msg, None);
                            controller.shutdown().await;
                            anyhow::bail!("{msg}");
                        }
                        snap.agent_name = agent_sel.clone();
                    }
                    if opts.model.is_some() || effort_override.is_some() {
                        let target_model = opts
                            .model
                            .as_deref()
                            .unwrap_or_else(|| snap.model_state.current_model_id.as_str())
                            .to_owned();
                        if let Err(e) =
                            controller.switch_model(&target_model, effort_override).await
                        {
                            let msg = format!("Couldn't set model '{target_model}': {e}");
                            emitter.on_error(&msg, None);
                            controller.shutdown().await;
                            anyhow::bail!("{msg}");
                        }
                        snap.model_state.current_model_id = target_model.into();
                    }
                    if (cli_tools_parsed.is_some()
                        || cli_disallowed_parsed.is_some()
                        || opts.rules.is_some())
                        && let Err(e) = controller
                            .apply_cli_session_overrides(
                                cli_tools_parsed.clone(),
                                cli_disallowed_parsed.clone(),
                                opts.rules.clone(),
                            )
                            .await
                    {
                        let msg = format!("Failed to apply CLI overrides: {e}");
                        emitter.on_error(&msg, None);
                        controller.shutdown().await;
                        anyhow::bail!("{msg}");
                    }
                    Ok(snap)
                }
                Err(e) => Err(e),
            }
        }
    };

    let snap = match opened_snap {
        Ok(s) => s,
        Err(e) => {
            let msg = format!("Couldn't create session: {e}");
            emitter.on_error(&msg, None);
            controller.shutdown().await;
            anyhow::bail!("{msg}");
        }
    };

    let current_model = snap.model_state.current_model_id.as_str().to_owned();
    let context_window = snap
        .model_state
        .available_models
        .iter()
        .find(|m| m.model_id == snap.model_state.current_model_id)
        .and_then(|m| m.context_window);

    emitter.begin_session(SessionContext {
        session_id: snap.session_id.clone(),
        model: (!current_model.is_empty()).then_some(current_model),
        cwd: snap.cwd.to_string_lossy().into_owned(),
        permission_mode: Some(opts.permission_mode.as_canonical().to_owned()),
        mcp_servers,
        include_partial_messages: opts.include_partial_messages,
        context_window,
    });

    let baseline_turn_id = controller
        .latest_main_turn_id_for(Some(&snap.session_id))
        .await;
    let baseline_message_index = snap.history.latest_index;
    let headless_prompt_id = format!("headless-{}", uuid::Uuid::new_v4());

    let parts = prompt.into_content_parts();
    emitter.mark_prompt_started();
    if let Err(e) = controller
        .submit_prompt_with_skills_for(
            Some(&snap.session_id),
            parts,
            Vec::new(),
            false,
            Some(&headless_prompt_id),
        )
        .await
    {
        let msg = e.to_string();
        emitter.on_error(&msg, None);
        controller.shutdown().await;
        return Err(e);
    }

    let outcome = run_headless_event_loop(
        &controller,
        &mut rx,
        &mut emitter,
        &snap.session_id,
        Some(&headless_prompt_id),
        baseline_turn_id.as_deref(),
        baseline_message_index,
        &opts,
        cancel,
    )
    .await;

    controller.shutdown().await;
    crate::unified_log::flush_blocking().await;

    if let Some(err) = emitter.take_output_error() {
        return Err(anyhow::Error::new(err).context("headless: stdout write failed"));
    }
    outcome
}

async fn read_assistant_messages_since(
    controller: &Arc<RuntimeController>,
    session_id: &str,
    baseline_message_index: Option<u64>,
) -> Vec<TranscriptMessage> {
    let mut collected = Vec::new();
    let mut cursor = baseline_message_index;
    for _ in 0..16 {
        let query = match cursor {
            Some(after_index) => HistoryPageQuery::After {
                after_index,
                limit: 256,
            },
            None => HistoryPageQuery::Latest { limit: 256 },
        };
        let Ok(page) = controller
            .read_messages_page(session_id, "main", query, None)
            .await
        else {
            break;
        };
        let has_newer = page.has_newer;
        let next_cursor = page.newest_index;
        for msg in page.messages {
            if msg.role == "assistant" && !msg.synthetic {
                collected.push(msg);
            }
        }
        if !has_newer || next_cursor.is_none() || next_cursor == cursor {
            break;
        }
        cursor = next_cursor;
    }
    collected
}

async fn has_unsettled_newer_main_turn(
    controller: &RuntimeController,
    session_id: &str,
    current_turn_id: Option<&str>,
    settled_turn_ids: &HashSet<String>,
) -> bool {
    controller
        .latest_main_turn_id_for(Some(session_id))
        .await
        .is_some_and(|latest_tid| {
            current_turn_id != Some(latest_tid.as_str()) && !settled_turn_ids.contains(&latest_tid)
        })
}

#[allow(clippy::too_many_arguments)]
async fn run_headless_event_loop(
    controller: &Arc<RuntimeController>,
    rx: &mut RuntimeEventReceiver,
    emitter: &mut HeadlessEmitter,
    session_id: &str,
    prompt_id: Option<&str>,
    baseline_turn_id: Option<&str>,
    baseline_message_index: Option<u64>,
    opts: &HeadlessOptions,
    cancel: CancellationToken,
) -> Result<()> {
    let mut seen_tool_calls = HashSet::new();
    let mut settled_turn_ids = HashSet::new();
    let mut last_completed_turn_id: Option<String> = None;
    let mut bg_wait_deadline: Option<tokio::time::Instant> = None;
    let mut bg_poll_tick = tokio::time::interval(Duration::from_millis(100));
    bg_poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut saw_lag_or_snapshot = false;
    let mut needs_reconcile = false;

    loop {
        if emitter.write_error.is_some() {
            let _ = controller.cancel_turn(true).await;
            break Ok(());
        }

        let wait_bg_active = bg_wait_deadline.is_some();
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = controller.cancel_turn(true).await;
                let drain_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                let mut settled = false;
                while let Ok(recv_res) = tokio::time::timeout_at(drain_deadline, rx.recv()).await {
                    match recv_res {
                        Ok(env) if env.session_id.as_deref().is_some_and(|sid| sid != session_id) => {}
                        Ok(env) => match env.event {
                            RuntimeEvent::TurnCancelled { conversation_id, turn_id, .. }
                                if conversation_id == "main" =>
                            {
                                emitter.on_end("cancelled", session_id, &turn_id);
                                settled = true;
                                break;
                            }
                            RuntimeEvent::TurnCompleted {
                                conversation_id,
                                turn_id,
                                usage,
                                structured_output,
                                ..
                            } if conversation_id == "main" => {
                                if saw_lag_or_snapshot {
                                    let msgs = read_assistant_messages_since(
                                        controller,
                                        session_id,
                                        baseline_message_index,
                                    )
                                    .await;
                                    emitter.reconcile_persisted_messages(&mut seen_tool_calls, &msgs);
                                }
                                emitter.usage = serde_json::to_value(&usage).ok();
                                if opts.json_schema.is_some() {
                                    emitter.structured_output = structured_output.map(Ok);
                                }
                                emitter.on_end("end_turn", session_id, &turn_id);
                                settled = true;
                                break;
                            }
                            RuntimeEvent::TurnFailed {
                                conversation_id,
                                code,
                                message,
                                ..
                            } if conversation_id == "main" => {
                                let override_reason = headless_turn_failed_stop_reason(&code);
                                emitter.on_error(&message, override_reason);
                                return Err(anyhow::anyhow!("{message}"));
                            }
                            RuntimeEvent::Snapshot(_) => {
                                saw_lag_or_snapshot = true;
                                if let Ok(reconciled) = controller
                                    .reconcile_main_turn_for(
                                        Some(session_id),
                                        prompt_id,
                                        baseline_turn_id,
                                        baseline_message_index,
                                    )
                                    .await
                                {
                                    match reconciled {
                                        MainTurnReconcileState::Active => {}
                                        MainTurnReconcileState::Cancelled(done) => {
                                            emitter.usage = serde_json::to_value(&done.usage).ok();
                                            emitter.on_end("cancelled", session_id, &done.turn_id);
                                            settled = true;
                                            break;
                                        }
                                        MainTurnReconcileState::Completed(done) => {
                                            emitter.reconcile_persisted_messages(
                                                &mut seen_tool_calls,
                                                &done.assistant_messages,
                                            );
                                            emitter.usage = serde_json::to_value(&done.usage).ok();
                                            if opts.json_schema.is_some() {
                                                emitter.structured_output =
                                                    done.structured_output.map(Ok);
                                            }
                                            emitter.on_end("end_turn", session_id, &done.turn_id);
                                            settled = true;
                                            break;
                                        }
                                        MainTurnReconcileState::Failed(failed) => {
                                            emitter.usage =
                                                serde_json::to_value(&failed.usage).ok();
                                            let override_reason =
                                                headless_turn_failed_stop_reason(&failed.code);
                                            emitter.on_error(&failed.message, override_reason);
                                            return Err(anyhow::anyhow!("{}", failed.message));
                                        }
                                    }
                                }
                            }
                            _ => {}
                        },
                        Err(RuntimeRecvError::Lagged(skipped)) => {
                            tracing::warn!(
                                skipped,
                                "headless: runtime event receiver shed streaming deltas during cancel drain"
                            );
                            saw_lag_or_snapshot = true;
                        }
                        Err(RuntimeRecvError::Closed) => break,
                    }
                }
                if !settled {
                    if saw_lag_or_snapshot
                        && let Ok(reconciled) = controller
                            .reconcile_main_turn_for(
                                Some(session_id),
                                prompt_id,
                                baseline_turn_id,
                                baseline_message_index,
                            )
                            .await
                    {
                        match reconciled {
                            MainTurnReconcileState::Completed(done) => {
                                emitter.reconcile_persisted_messages(
                                    &mut seen_tool_calls,
                                    &done.assistant_messages,
                                );
                                emitter.usage = serde_json::to_value(&done.usage).ok();
                                if opts.json_schema.is_some() {
                                    emitter.structured_output = done.structured_output.map(Ok);
                                }
                                emitter.on_end("end_turn", session_id, &done.turn_id);
                                settled = true;
                            }
                            MainTurnReconcileState::Failed(failed) => {
                                emitter.usage = serde_json::to_value(&failed.usage).ok();
                                let override_reason =
                                    headless_turn_failed_stop_reason(&failed.code);
                                emitter.on_error(&failed.message, override_reason);
                                return Err(anyhow::anyhow!("{}", failed.message));
                            }
                            MainTurnReconcileState::Cancelled(done) => {
                                emitter.usage = serde_json::to_value(&done.usage).ok();
                                emitter.on_end("cancelled", session_id, &done.turn_id);
                                settled = true;
                            }
                            MainTurnReconcileState::Active => {}
                        }
                    }
                    if !settled {
                        emitter.on_end("cancelled", session_id, "");
                    }
                }
                break Ok(());
            }
            recv_res = rx.recv() => {
                let env = match recv_res {
                    Ok(env) => env,
                    Err(RuntimeRecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            skipped,
                            "headless: runtime event receiver shed streaming deltas; scheduling authoritative turn reconciliation"
                        );
                        saw_lag_or_snapshot = true;
                        needs_reconcile = true;
                        continue;
                    }
                    Err(RuntimeRecvError::Closed) => {
                        let msg = "Runtime event stream closed unexpectedly";
                        emitter.on_error(msg, None);
                        break Err(anyhow::anyhow!(msg));
                    }
                };
                if env
                    .session_id
                    .as_deref()
                    .is_some_and(|sid| sid != session_id)
                {
                    continue;
                }

                match env.event {
                    RuntimeEvent::Snapshot(snap_ev) => {
                        tracing::warn!(
                            session_id = %snap_ev.session_id,
                            "headless: received watch recovery snapshot; scheduling authoritative turn reconciliation"
                        );
                        saw_lag_or_snapshot = true;
                        needs_reconcile = true;
                    }
                    RuntimeEvent::TextDelta {
                        conversation_id,
                        request_ref,
                        attempt,
                        delta,
                        ..
                    } if conversation_id == "main" => {
                        if !delta.is_empty() {
                            emitter.note_attempt_boundary(request_ref.as_deref(), attempt);
                            emitter.on_text_chunk(&delta);
                        }
                    }
                    RuntimeEvent::ReasoningDelta {
                        conversation_id,
                        request_ref,
                        attempt,
                        delta,
                        ..
                    } if conversation_id == "main" => {
                        if !delta.is_empty() {
                            emitter.note_attempt_boundary(request_ref.as_deref(), attempt);
                            emitter.on_thought_chunk(&delta);
                        }
                    }
                    RuntimeEvent::AttemptRetry {
                        conversation_id,
                        purpose,
                        request_ref,
                        failed_attempt,
                        had_delta,
                        ..
                    } if conversation_id == "main" && purpose == "turn" && had_delta => {
                        emitter.discard_failed_attempt_buffers(&request_ref, failed_attempt);
                    }
                    RuntimeEvent::ToolCallState {
                        conversation_id,
                        call_id,
                        tool_name,
                        status,
                        raw_input,
                        output_text,
                        is_error,
                        ..
                    } if conversation_id == "main" => {
                        for stream_ev in map_tool_lifecycle_events(
                            &mut seen_tool_calls,
                            &call_id,
                            &tool_name,
                            status,
                            raw_input,
                            output_text,
                            is_error,
                        ) {
                            emitter.reduce_and_emit(stream_ev);
                        }
                    }
                    RuntimeEvent::InteractionRequested(prompt) => {
                        let (interaction_id, resolution) =
                            interaction_resolution_for_headless(&prompt, opts.permission_mode);
                        let _ = controller
                            .resolve_interaction(interaction_id, resolution)
                            .await;
                    }
                    RuntimeEvent::CompactionStarted {
                        conversation_id, ..
                    } if conversation_id == "main" => {
                        emitter.on_lifecycle(Lifecycle::CompactStarted { percentage: 0 });
                    }
                    RuntimeEvent::CompactionSettled {
                        conversation_id,
                        trigger,
                        compacted: true,
                        before_tokens,
                        ..
                    } if conversation_id == "main" => {
                        emitter.on_lifecycle(Lifecycle::CompactCompleted {
                            pre_tokens: before_tokens.unwrap_or(0),
                            async_compact: trigger == "async",
                        });
                    }
                    RuntimeEvent::TurnStarted {
                        conversation_id, ..
                    } if conversation_id == "main" => {
                        // A wake/summary turn has started on `main`: keep streaming until it settles.
                        last_completed_turn_id = None;
                    }
                    RuntimeEvent::TurnCompleted {
                        conversation_id,
                        turn_id,
                        usage,
                        structured_output,
                        ..
                    } if conversation_id == "main" => {
                        needs_reconcile = false;
                        settled_turn_ids.insert(turn_id.clone());
                        if saw_lag_or_snapshot {
                            let msgs = read_assistant_messages_since(
                                controller,
                                session_id,
                                baseline_message_index,
                            )
                            .await;
                            emitter.reconcile_persisted_messages(&mut seen_tool_calls, &msgs);
                        }
                        emitter.usage = serde_json::to_value(&usage).ok();
                        if opts.json_schema.is_some() {
                            emitter.structured_output = structured_output.map(Ok);
                        }
                        if !opts.wait_for_background {
                            emitter.on_end("end_turn", session_id, &turn_id);
                            break Ok(());
                        }
                        last_completed_turn_id = Some(turn_id.clone());
                        let deadline = *bg_wait_deadline.get_or_insert_with(|| {
                            tokio::time::Instant::now() + opts.background_wait_timeout
                        });
                        let timed_out = tokio::time::Instant::now() >= deadline;
                        if timed_out || !controller.has_pending_background_or_root_work().await {
                            if !timed_out
                                && has_unsettled_newer_main_turn(
                                    controller,
                                    session_id,
                                    Some(&turn_id),
                                    &settled_turn_ids,
                                )
                                .await
                            {
                                needs_reconcile = true;
                                continue;
                            }
                            emitter.on_end("end_turn", session_id, &turn_id);
                            break Ok(());
                        }
                    }
                    RuntimeEvent::TurnFailed {
                        conversation_id,
                        code,
                        message,
                        ..
                    } if conversation_id == "main" => {
                        let stop_reason_override = headless_turn_failed_stop_reason(&code);
                        emitter.on_error(&message, stop_reason_override);
                        break Err(anyhow::anyhow!("{message}"));
                    }
                    RuntimeEvent::TurnCancelled {
                        conversation_id,
                        turn_id,
                        ..
                    } if conversation_id == "main" => {
                        emitter.on_end("cancelled", session_id, &turn_id);
                        break Ok(());
                    }
                    _ => {}
                }
            }
            // Runs only after all immediately queued events in `rx` have been drained (biased select).
            _ = std::future::ready(()), if needs_reconcile => {
                needs_reconcile = false;
                match controller
                    .reconcile_main_turn_for(
                        Some(session_id),
                        prompt_id,
                        baseline_turn_id,
                        baseline_message_index,
                    )
                    .await
                {
                    Ok(MainTurnReconcileState::Active) => {}
                    Ok(MainTurnReconcileState::Completed(done)) => {
                        if !settled_turn_ids.insert(done.turn_id.clone()) {
                            continue;
                        }
                        emitter.reconcile_persisted_messages(
                            &mut seen_tool_calls,
                            &done.assistant_messages,
                        );
                        emitter.usage = serde_json::to_value(&done.usage).ok();
                        if opts.json_schema.is_some() {
                            emitter.structured_output = done.structured_output.map(Ok);
                        }
                        if !opts.wait_for_background {
                            emitter.on_end("end_turn", session_id, &done.turn_id);
                            break Ok(());
                        }
                        last_completed_turn_id = Some(done.turn_id.clone());
                        let deadline = *bg_wait_deadline.get_or_insert_with(|| {
                            tokio::time::Instant::now() + opts.background_wait_timeout
                        });
                        let timed_out = tokio::time::Instant::now() >= deadline;
                        if timed_out || !controller.has_pending_background_or_root_work().await {
                            if !timed_out
                                && has_unsettled_newer_main_turn(
                                    controller,
                                    session_id,
                                    Some(&done.turn_id),
                                    &settled_turn_ids,
                                )
                                .await
                            {
                                needs_reconcile = true;
                                continue;
                            }
                            emitter.on_end("end_turn", session_id, &done.turn_id);
                            break Ok(());
                        }
                    }
                    Ok(MainTurnReconcileState::Failed(failed)) => {
                        emitter.usage = serde_json::to_value(&failed.usage).ok();
                        let stop_reason_override = headless_turn_failed_stop_reason(&failed.code);
                        emitter.on_error(&failed.message, stop_reason_override);
                        break Err(anyhow::anyhow!("{}", failed.message));
                    }
                    Ok(MainTurnReconcileState::Cancelled(done)) => {
                        emitter.usage = serde_json::to_value(&done.usage).ok();
                        emitter.on_end("cancelled", session_id, &done.turn_id);
                        break Ok(());
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "headless: authoritative turn reconciliation failed"
                        );
                    }
                }
            }
            _ = bg_poll_tick.tick(), if wait_bg_active && !needs_reconcile => {
                let timed_out = bg_wait_deadline
                    .is_some_and(|deadline| tokio::time::Instant::now() >= deadline);
                if timed_out
                    || (last_completed_turn_id.is_some()
                        && !controller.has_pending_background_or_root_work().await)
                {
                    if !timed_out
                        && has_unsettled_newer_main_turn(
                            controller,
                            session_id,
                            last_completed_turn_id.as_deref(),
                            &settled_turn_ids,
                        )
                        .await
                    {
                        needs_reconcile = true;
                        continue;
                    }
                    if saw_lag_or_snapshot {
                        let msgs = read_assistant_messages_since(
                            controller,
                            session_id,
                            baseline_message_index,
                        )
                        .await;
                        emitter.reconcile_persisted_messages(&mut seen_tool_calls, &msgs);
                    }
                    let tid = last_completed_turn_id.as_deref().unwrap_or("");
                    emitter.on_end("end_turn", session_id, tid);
                    break Ok(());
                }
            }
        }
    }
}

fn headless_turn_failed_stop_reason(code: &str) -> Option<&'static str> {
    matches!(
        code,
        "context-overflow" | "context-length-exceeded" | "context_window_exceeded"
    )
    .then_some("context_window_exceeded")
}

#[cfg(test)]
#[path = "headless_tests.rs"]
mod tests;
