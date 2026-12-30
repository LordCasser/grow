//! Live session event drivers (`WatchStream`, HITL interactions, Goal, Scheduler) and tool/error/task-board projection.

use super::*;

/// Parse a Solaris call record's structured input (`prepared` object or `rawArguments`/`arguments` JSON).
///
/// Native Solaris reserved tools (`conversation_*`, `task_board`, `ask_user`, `load_skill`,
/// `search_skills`, `recall_context`, `read_artifact`, etc.) execute inside Solaris and bypass
/// Grow's `LiveToolGateState`, so `session.tool_value(&call_ref)` is the authoritative I/O source.
pub(crate) fn extract_tool_call_input(tool_val: &Value) -> Option<Value> {
    if let Some(prepared) = tool_val.get("prepared").filter(|v| !v.is_null()) {
        return Some(prepared.clone());
    }
    for key in ["rawArguments", "arguments"] {
        let Some(raw) = tool_val.get(key) else {
            continue;
        };
        if let Some(s) = raw.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
                && !parsed.is_null()
            {
                return Some(parsed);
            }
            return Some(Value::String(trimmed.to_owned()));
        }
        if !raw.is_null() {
            return Some(raw.clone());
        }
    }
    None
}

/// Parse a Solaris call record's structured output (`receiptContent`, `output`, or `result`,
/// or the structured top-level `tool_val` itself for builtins such as `read_artifact`).
pub(crate) fn extract_tool_call_output(tool_val: &Value) -> Option<Value> {
    for key in ["receiptContent", "output", "result"] {
        let Some(raw) = tool_val.get(key) else {
            continue;
        };
        if let Some(s) = raw.as_str() {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
                && matches!(parsed, Value::Object(_) | Value::Array(_))
            {
                return Some(parsed);
            }
            return Some(Value::String(s.to_owned()));
        }
        if !raw.is_null() {
            return Some(raw.clone());
        }
    }
    if let Some(obj) = tool_val.as_object() {
        let is_call_envelope = obj.contains_key("rawArguments")
            || obj.contains_key("prepared")
            || obj.contains_key("receiptContent")
            || (obj.contains_key("callRef")
                && (obj.contains_key("dispatchStarted")
                    || obj.contains_key("turnId")
                    || obj.contains_key("requestId")
                    || obj.contains_key("conversationId")));
        if !obj.is_empty() && !is_call_envelope {
            return Some(tool_val.clone());
        }
    }
    None
}

pub(super) fn is_read_artifact_tool_name(tool_name: &str) -> bool {
    tool_name
        .strip_prefix("Grow:")
        .or_else(|| tool_name.strip_prefix("GrowHashline:"))
        .unwrap_or(tool_name)
        == "read_artifact"
}

pub(super) fn extract_artifact_ref_from_value(val: &Value) -> Option<String> {
    val.get("artifactRef")
        .or_else(|| val.pointer("/continuation/artifactRef"))
        .or_else(|| val.get("ref"))
        .or_else(|| val.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(super) fn summarize_artifact_source_label(tool_name: &str, raw_input: Option<&Value>) -> String {
    let short = tool_name
        .strip_prefix("Grow:")
        .or_else(|| tool_name.strip_prefix("GrowHashline:"))
        .unwrap_or(tool_name);
    let hint = raw_input.and_then(|v| match short {
        "read_file" | "hashline_read" => v
            .get("target_file")
            .or_else(|| v.get("file_path"))
            .or_else(|| v.get("path"))
            .and_then(Value::as_str)
            .and_then(|p| std::path::Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(str::to_owned),
        "run_terminal_command" | "bash" => v
            .get("command")
            .and_then(Value::as_str)
            .map(|cmd| single_line_preview(cmd, 28)),
        "grep" | "hashline_grep" => v
            .get("pattern")
            .and_then(Value::as_str)
            .map(|p| single_line_preview(p, 24)),
        _ => None,
    });
    match (short, hint) {
        ("run_terminal_command" | "bash", Some(h)) if !h.is_empty() => format!("bash · {h}"),
        ("run_terminal_command" | "bash", _) => "bash".to_owned(),
        ("read_file" | "hashline_read", Some(h)) if !h.is_empty() => h,
        (name, Some(h)) if !h.is_empty() => format!("{name} · {h}"),
        (name, _) => name.to_owned(),
    }
}

pub(super) fn format_artifact_source_label(source: &ArtifactSource, raw_input: Option<&Value>) -> Option<String> {
    match source.kind {
        ArtifactSourceKind::ToolContinuation
        | ArtifactSourceKind::ToolEvidence
        | ArtifactSourceKind::ToolArguments
        | ArtifactSourceKind::ToolPrepared
        | ArtifactSourceKind::ToolImage => {
            let tool = source.tool_name.as_deref().unwrap_or("tool");
            Some(summarize_artifact_source_label(tool, raw_input))
        }
        ArtifactSourceKind::ResponseBody => {
            let label = match (source.purpose.as_deref(), source.model.as_deref()) {
                (Some(p), Some(m)) if !m.is_empty() => format!("{p} · {m}"),
                (_, Some(m)) if !m.is_empty() => format!("response · {m}"),
                (Some(p), _) if !p.is_empty() => format!("{p} response"),
                _ => "model response".to_owned(),
            };
            Some(label)
        }
        ArtifactSourceKind::MessageImage => {
            if let Some(ref tool) = source.tool_name {
                Some(summarize_artifact_source_label(tool, raw_input))
            } else {
                let role = source.role.as_deref().unwrap_or("message");
                Some(format!("{role} image"))
            }
        }
    }
}

pub(super) fn resolve_artifact_source_label<R: IndexedHistoryReader>(
    reader: &R,
    gate: Option<&LiveToolGateState>,
    artifact_ref: &str,
) -> Option<String> {
    let source = reader.artifact_source(artifact_ref, None).ok().flatten()?;
    let producer_input = source.call_ref.as_deref().and_then(|call_ref| {
        if let Some(cached) = gate.and_then(|g| g.get_call_io(call_ref).raw_input) {
            return Some(cached);
        }
        reader
            .tool_facts_by_refs(
                &[call_ref],
                ToolFactsByRefsOptions::new().with_include_arguments(true),
            )
            .ok()
            .and_then(|res| res.items.into_iter().next())
            .and_then(|fact| extract_tool_call_input(&fact))
    });
    format_artifact_source_label(&source, producer_input.as_ref())
}

pub(super) fn enrich_transcript_read_artifacts<R: IndexedHistoryReader>(
    reader: &R,
    messages: &mut [TranscriptMessage],
) {
    for msg in messages {
        for tc in &mut msg.tool_calls {
            if !is_read_artifact_tool_name(&tc.name) {
                continue;
            }
            let art_ref = extract_artifact_ref_from_value(&tc.arguments).or_else(|| {
                tc.result_text
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .as_ref()
                    .and_then(extract_artifact_ref_from_value)
            });
            if let Some(aref) = art_ref
                && let Some(label) = resolve_artifact_source_label(reader, None, &aref)
                && let Value::Object(ref mut obj) = tc.arguments
            {
                obj.entry("artifactSource".to_owned())
                    .or_insert_with(|| Value::String(label));
            }
        }
    }
}

pub(super) fn parse_tool_call_schedule(ev: &Value) -> Option<ToolCallSchedule> {
    let sched = ev.get("schedule")?.as_object()?;
    let batch_ref = sched
        .get("batchRef")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let ack = sched
        .get("ack")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let delivered = sched
        .get("delivered")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(ToolCallSchedule {
        batch_ref,
        ack,
        delivered,
    })
}

pub(super) fn classify_tool_call_lifecycle(
    ev: &Value,
    schedule: Option<&ToolCallSchedule>,
) -> ToolCallLifecycle {
    let status_raw = ev.get("status").and_then(Value::as_str).unwrap_or("queued");
    match status_raw {
        "awaiting_approval" => ToolCallLifecycle::AwaitingApproval,
        "backgrounded" => ToolCallLifecycle::Backgrounded,
        "succeeded" | "completed" => ToolCallLifecycle::Completed,
        "failed" | "denied" => ToolCallLifecycle::Failed,
        "cancelled" | "not-executed" => ToolCallLifecycle::Cancelled,
        "running" => {
            let has_interaction = ev
                .get("interactionId")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            let dispatch_started = ev.get("dispatchStarted").and_then(Value::as_bool);
            // A domain tool retains its approval ID after dispatch. The built-in
            // ask_user opens its interaction inside the dispatched call.
            if has_interaction {
                return if dispatch_started == Some(true)
                    && ev.get("name").and_then(Value::as_str) != Some("ask_user")
                {
                    ToolCallLifecycle::Running
                } else {
                    ToolCallLifecycle::AwaitingApproval
                };
            }
            let ack = schedule.and_then(|s| s.ack.as_deref());
            if ack == Some("queued") || (dispatch_started == Some(false) && ack != Some("running")) {
                ToolCallLifecycle::Queued
            } else {
                ToolCallLifecycle::Running
            }
        }
        _ => ToolCallLifecycle::Queued,
    }
}

pub(super) fn tool_error_code(ev: &Value) -> Option<&str> {
    ev.get("errorCode")
        .or_else(|| ev.pointer("/error/code"))
        .and_then(Value::as_str)
}

// A timeout or cancellation can supersede a tool's own result. Fill only a
// matching code-only failure, keeping any concrete SDK explanation intact.
pub(super) fn host_tool_message<'a>(ev: &Value, error: &'a solaris_agent::Error) -> Option<&'a Value> {
    if tool_error_code(ev)? != error.code
        || ev
            .pointer("/error/message")
            .is_some_and(|msg| msg != &error.code)
    {
        return None;
    }
    error.details.as_ref()?.get("message")
}

pub(super) fn extract_tool_error_text(
    ev: &Value,
    host_error: Option<&solaris_agent::Error>,
) -> Option<String> {
    let base = ev
        .pointer("/error/details/message")
        .or_else(|| host_tool_message(ev, host_error?))
        .or_else(|| ev.pointer("/error/message"))
        .or_else(|| ev.pointer("/error/details/reason"))
        .or_else(|| ev.pointer("/error/details/error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| tool_error_code(ev).map(str::trim).filter(|s| !s.is_empty()));
    let uncertain = ev
        .get("effectUncertain")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match (base, uncertain) {
        (Some(msg), true) => Some(format!("{msg} (effect uncertain)")),
        (Some(msg), false) => Some(msg.to_owned()),
        (None, true) => Some("Failed (effect uncertain)".to_owned()),
        (None, false) => None,
    }
}

pub(super) fn format_duration_ms_compact(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms % 1_000 == 0 {
        format!("{}s", ms / 1_000)
    } else {
        format!("{:.1}s", (ms as f64) / 1_000.0)
    }
}

pub(super) fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Sanitize unredacted upstream error prose from Solaris `v1.1.0` (`<= 4096` UTF-8 bytes)
/// into terminal-safe single-line text by stripping ANSI/VT escapes, control characters,
/// and Unicode bidi overrides, and collapsing whitespace.
pub(super) fn sanitize_upstream_error_message(raw: &str) -> Option<String> {
    // `strip-ansi-escapes` (`vte::Performer::execute`) only keeps `\n` and silently drops
    // `\r`, `\t`, `\x0B`, and `\x0C`, which would glue adjacent words together.
    let pre_normalized: String = raw
        .chars()
        .map(|ch| match ch {
            '\r' | '\t' | '\x0B' | '\x0C' | '\u{0085}' => '\n',
            other => other,
        })
        .collect();
    let stripped = strip_ansi_escapes::strip_str(&pre_normalized);
    let cleaned: String = stripped
        .chars()
        .filter_map(|ch| match ch {
            '\n' | '\u{0085}' => Some(' '),
            c if c.is_control() || is_bidi_control(c) => None,
            c => Some(c),
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then_some(collapsed)
}

/// Format Solaris `v0.13.0`–`v1.1.0` structured diagnostics (`public_diagnostics`) into a
/// human-readable summary, preserving bounded sanitized `upstream.message` after `" — "`.
pub(super) fn format_runtime_error_details(d: &serde_json::Map<String, Value>) -> Option<String> {
    let transport = d.get("transport").and_then(Value::as_object);
    let upstream = d.get("upstream").and_then(Value::as_object);
    let mut parts: Vec<String> = Vec::new();
    if let Some(src) = transport
        .and_then(|t| t.get("source"))
        .or_else(|| d.get("source"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(src.to_owned());
    }
    if let Some(status) = transport
        .and_then(|t| t.get("status"))
        .or_else(|| d.get("status"))
        .and_then(Value::as_u64)
    {
        parts.push(format!("HTTP {status}"));
    }
    let upstream_type = upstream
        .and_then(|u| u.get("type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(ut) = upstream_type {
        parts.push(ut.to_owned());
    }
    let upstream_code = upstream
        .and_then(|u| u.get("code"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|uc| upstream_type.is_none_or(|ut| !uc.eq_ignore_ascii_case(ut)));
    if let Some(uc) = upstream_code {
        parts.push(uc.to_owned());
    }
    let invalid_code = d
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|ic| {
            upstream_type.is_none_or(|ut| !ic.eq_ignore_ascii_case(ut))
                && upstream_code.is_none_or(|uc| !ic.eq_ignore_ascii_case(uc))
        });
    if let Some(ic) = invalid_code {
        parts.push(ic.to_owned());
    }
    if let Some(reason) = d
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(reason.to_owned());
    }
    if let (Some(est), Some(avail)) = (
        d.get("estimatedInputTokens").and_then(Value::as_u64),
        d.get("availableInputTokens").and_then(Value::as_u64),
    ) {
        parts.push(format!("{est} > {avail} input tokens"));
    }
    if let Some(retry_after_ms) = d.get("retryAfterMs").and_then(Value::as_u64) {
        parts.push(format!(
            "retry after {}",
            format_duration_ms_compact(retry_after_ms)
        ));
    }
    if let Some(limit_ms) = d.get("limit").and_then(Value::as_u64) {
        parts.push(format!("limit {}", format_duration_ms_compact(limit_ms)));
    }
    if let Some(bytes) = transport
        .and_then(|t| t.get("bytes"))
        .or_else(|| d.get("bytes"))
        .and_then(Value::as_u64)
    {
        parts.push(format!("{bytes} B"));
    }
    if let Some(ms) = transport
        .and_then(|t| t.get("elapsedMs"))
        .or_else(|| d.get("elapsedMs"))
        .and_then(Value::as_u64)
    {
        parts.push(format_duration_ms_compact(ms));
    }
    let meta = (!parts.is_empty()).then(|| parts.join(", "));
    let upstream_msg = upstream
        .and_then(|u| u.get("message"))
        .and_then(Value::as_str)
        .and_then(sanitize_upstream_error_message)
        .filter(|msg| {
            meta.is_none()
                || (upstream_type.is_none_or(|ut| !msg.eq_ignore_ascii_case(ut))
                    && upstream_code.is_none_or(|uc| !msg.eq_ignore_ascii_case(uc))
                    && invalid_code.is_none_or(|ic| !msg.eq_ignore_ascii_case(ic)))
        });
    match (meta, upstream_msg) {
        (Some(m), Some(u)) => Some(format!("{m} — {u}")),
        (Some(m), None) => Some(m),
        (None, Some(u)) => Some(u),
        (None, None) => None,
    }
}

pub(super) fn format_turn_failed_watch_message(ev: &Value, code: &str) -> String {
    let raw_msg = ev
        .pointer("/error/message")
        .and_then(Value::as_str)
        .and_then(sanitize_upstream_error_message);
    let detail_str = ev
        .get("details")
        .and_then(Value::as_object)
        .or_else(|| ev.pointer("/error/details").and_then(Value::as_object))
        .and_then(format_runtime_error_details);
    match (raw_msg, detail_str) {
        (Some(msg), Some(det))
            if !msg.eq_ignore_ascii_case(code) && !msg.eq_ignore_ascii_case(&det) =>
        {
            format!("{msg} ({det})")
        }
        (_, Some(det)) => det,
        (Some(msg), None) => msg,
        (None, None) => code.to_owned(),
    }
}

/// Canonical user-facing `[code] <detail>` formatter shared by live `RuntimeEvent::TurnFailed`
/// handling and persisted-turn reconciliation (`query_prompt_status_for`).
pub fn format_turn_failed_detail(code: &str, message: &str) -> String {
    let code = code.trim();
    let msg = message.trim();
    if code.is_empty() {
        return msg.to_owned();
    }
    if msg.is_empty() || msg.eq_ignore_ascii_case(code) {
        let explanation = match code {
            "transport" => Some("Upstream connection interrupted"),
            "stream-idle-timeout" => Some("Model stream timed out waiting for output"),
            "incomplete-stream" => Some("Model stream ended before completion"),
            "invalid-stream" => Some("Upstream returned an invalid model stream"),
            "model-auth" => Some("Model provider authentication failed"),
            "model-error" => Some("Model provider returned an error"),
            "context-overflow" => Some("Request exceeded model context window"),
            "rate-limit" => Some("Provider rate limit exceeded"),
            "overloaded" => Some("Model provider overloaded"),
            "invalid-request" => Some("Provider rejected the request"),
            "turn-step-limit" => Some("Turn exceeded maximum step limit"),
            "turn-model-limit" => Some("Turn exceeded maximum model call limit"),
            "turn-tool-limit" => Some("Turn exceeded maximum tool call limit"),
            "turn-duration-exceeded" => Some("Turn exceeded maximum duration"),
            _ => None,
        };
        match explanation {
            Some(desc) => format!("[{code}] {desc}"),
            None => format!("[{code}]"),
        }
    } else {
        format!("[{code}] {msg}")
    }
}

pub(crate) fn parse_task_board_items(
    board: &Value,
) -> (Option<u64>, Option<String>, Vec<TodoItem>) {
    let rev = board.get("rev").and_then(Value::as_u64);
    let active_headline = board
        .get("activeHeadline")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let items = board
        .get("items")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let title = item
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())?;
                    let status = match item.get("status").and_then(Value::as_str) {
                        Some("in_progress") => TodoStatus::InProgress,
                        Some("blocked") => TodoStatus::Blocked,
                        Some("done") => TodoStatus::Completed,
                        Some("skipped") => TodoStatus::Cancelled,
                        _ => TodoStatus::Pending,
                    };
                    let mut meta_obj = serde_json::Map::new();
                    if let Some(id) = item.get("id").and_then(Value::as_str) {
                        meta_obj.insert("id".to_owned(), Value::String(id.to_owned()));
                    }
                    if let Some(note) = item.get("note").and_then(Value::as_str)
                        && !note.trim().is_empty()
                    {
                        meta_obj.insert("note".to_owned(), Value::String(note.to_owned()));
                    }
                    Some(TodoItem {
                        content: title.to_owned(),
                        priority: TodoPriority::Medium,
                        status,
                        meta: (!meta_obj.is_empty()).then_some(Value::Object(meta_obj)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    (rev, active_headline, items)
}

/// Spawn the `WatchStream` event driver with automatic `slow-observer` reconnect,
/// staged control flush, `DraftQueue` idle pop (honoring `held_by_edit_id`), and `Goal` cross-safe-point continuation.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_watch_driver(
    state_weak: Weak<ActiveSessionState>,
    controller_weak: Weak<RuntimeController>,
    session: Arc<Session>,
    draft_queue: Arc<RwLock<DraftQueue>>,
    goal_state: Arc<RwLock<Option<GoalState>>>,
    gate: Arc<LiveToolGateState>,
    recap_gate: Arc<RecapGateState>,
    event_tx: RuntimeEventSender,
) -> tokio::task::JoinHandle<()> {
    // Register the initial `WatchStream` synchronously BEFORE `open_or_create_volume` returns so
    // an immediate Turn 1 submission can never race ahead of watch subscription.
    let options = WatchOptions::new()
        .with_exclude_types(["snapshot", "activity", "skills_changed"])
        .with_coalesce_deltas(true);
    let mut initial_stream = session.watch_with(options.clone()).ok();
    tokio::spawn(async move {
        let mut reconnected = false;
        let mut seen_subagents: HashSet<String> = HashSet::new();
        loop {
            let mut stream = match initial_stream.take() {
                Some(s) => s,
                None => match session.watch_with(options.clone()) {
                    Ok(s) => s,
                    Err(_) => break,
                },
            };
            if reconnected {
                seen_subagents.clear();
                if let Some(state) = state_weak.upgrade() {
                    if let Some(ctrl) = controller_weak.upgrade() {
                        let snap = build_runtime_snapshot(&state, &ctrl.config.read());
                        let _ = event_tx.send(RuntimeEvent::Snapshot(Box::new(snap)));
                    }
                    if !is_root_conversation_active(&state.session) {
                        let _ = flush_pending_controls_if_idle(&state, &event_tx).await;
                        let _ = drain_next_ready_draft_if_idle(&state, &event_tx).await;
                    }
                }
            }
            let mut reconnect = false;
            while let Some(item) = stream.next().await {
                match item {
                    Ok(ev) => {
                        project_watch_event(
                            &ev,
                            &state_weak,
                            &controller_weak,
                            &session,
                            &draft_queue,
                            &goal_state,
                            &gate,
                            &recap_gate,
                            &event_tx,
                            &mut seen_subagents,
                        )
                        .await;
                    }
                    Err(err) if err.code == "slow-observer" => {
                        reconnect = true;
                        reconnected = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
            if !reconnect {
                break;
            }
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn publish_live_usage_and_goal(
    session: &Arc<Session>,
    state_weak: &Weak<ActiveSessionState>,
    goal_state: &Arc<RwLock<Option<GoalState>>>,
    gate: &Arc<LiveToolGateState>,
    event_tx: &RuntimeEventSender,
    force: bool,
    persist_goal: bool,
    refresh_main_context: bool,
) {
    let usage = read_prompt_usage(session, None, None);
    let totals = GoalUsageTotals::from_prompt_usage_model(&usage.totals);
    let prev_total = gate
        .last_published_usage_tokens
        .load(Ordering::Acquire);
    if force || totals.total_tokens != prev_total {
        gate.last_published_usage_tokens
            .store(totals.total_tokens, Ordering::Release);
        let _ = event_tx.send(RuntimeEvent::UsageUpdated(usage));
        let updated_goal = {
            let mut g = goal_state.write();
            if let Some(ref mut goal) = *g {
                let changed = goal.record_session_usage(&totals);
                if changed || force {
                    Some((goal.clone(), changed))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((goal_snap, changed)) = updated_goal {
            if let Some(state) = state_weak.upgrade() {
                let meta_snap = {
                    let mut m = state.meta.write();
                    m.goal_state = Some(goal_snap.clone());
                    m.clone()
                };
                if persist_goal && changed {
                    persist_session_metadata(session, &meta_snap).await;
                }
            }
            let _ = event_tx.send(RuntimeEvent::GoalUpdated(Some(goal_snap)));
        }
    }
    if force || refresh_main_context {
        let ctx = read_context_info(session);
        let prev_ctx = gate
            .last_published_context_tokens
            .load(Ordering::Acquire);
        if force || ctx.used != prev_ctx {
            gate.last_published_context_tokens
                .store(ctx.used, Ordering::Release);
            let _ = event_tx.send(RuntimeEvent::ContextUpdated(ctx));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn project_watch_event(
    ev: &Value,
    state_weak: &Weak<ActiveSessionState>,
    controller_weak: &Weak<RuntimeController>,
    session: &Arc<Session>,
    draft_queue: &Arc<RwLock<DraftQueue>>,
    goal_state: &Arc<RwLock<Option<GoalState>>>,
    gate: &Arc<LiveToolGateState>,
    recap_gate: &Arc<RecapGateState>,
    event_tx: &RuntimeEventSender,
    seen_subagents: &mut HashSet<String>,
) {
    let Some(ev_type) = ev.get("type").and_then(Value::as_str) else {
        return;
    };
    let cid = ev
        .get("conversationId")
        .and_then(Value::as_str)
        .unwrap_or("main")
        .to_owned();
    let tid = ev
        .get("turnId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    if cid != "main" {
        let first_seen = !seen_subagents.contains(&cid);
        if (first_seen
            || matches!(
                ev_type,
                "turn_started" | "conversation_state" | "conversation_binding"
            ))
            && let Some(entry) = build_subagent_entry_by_id(session, gate, &cid, first_seen)
        {
            if entry.initial_prompt.is_some() || !entry.profile_id.is_empty() {
                seen_subagents.insert(cid.clone());
            }
            if let Some(ref prompt) = entry.initial_prompt {
                if let Some(explicit) = extract_explicit_child_title(prompt) {
                    if gate.get_child_title(&cid).as_deref() != Some(explicit.as_str()) {
                        gate.record_child_title(cid.clone(), explicit.clone());
                        if let Some(state) = state_weak.upgrade() {
                            let meta_snap = {
                                let mut m = state.meta.write();
                                m.child_titles.insert(cid.clone(), explicit);
                                m.clone()
                            };
                            persist_session_metadata(session, &meta_snap).await;
                        }
                    }
                } else if gate.get_child_title(&cid).is_none()
                    && gate.claim_child_title_generation(&cid)
                {
                    let bg_session = Arc::clone(session);
                    let bg_gate = Arc::clone(gate);
                    let bg_state_weak = Weak::clone(state_weak);
                    let bg_event_tx = event_tx.clone();
                    let bg_cid = cid.clone();
                    let bg_prompt = prompt.clone();
                    let bg_title_model = controller_weak
                        .upgrade()
                        .and_then(|ctrl| ctrl.config.read().session_title_model.clone());
                    tokio::spawn(async move {
                        if let Ok(generated) =
                            run_child_conversation_title(&bg_session, &bg_cid, &bg_prompt, bg_title_model)
                                .await
                        {
                            bg_gate.record_child_title(bg_cid.clone(), generated.clone());
                            if let Some(st) = bg_state_weak.upgrade() {
                                let meta_snap = {
                                    let mut m = st.meta.write();
                                    m.child_titles.insert(bg_cid.clone(), generated);
                                    m.clone()
                                };
                                persist_session_metadata(&bg_session, &meta_snap).await;
                            }
                            if let Some(updated_entry) =
                                build_subagent_entry_by_id(&bg_session, &bg_gate, &bg_cid, false)
                            {
                                let _ = bg_event_tx.send(RuntimeEvent::SubagentUpdated(updated_entry));
                            }
                        }
                    });
                }
            }
            let _ = event_tx.send(RuntimeEvent::SubagentUpdated(entry));
        }
    }

    match ev_type {
        "delta" => {
            let txt = ev.get("text").and_then(Value::as_str).unwrap_or_default();
            if txt.is_empty() {
                return;
            }
            let request_ref = ev
                .get("requestRef")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let attempt = ev
                .get("attempt")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            match ev.get("kind").and_then(Value::as_str) {
                Some("thinking" | "reasoning") => {
                    let _ = event_tx.send(RuntimeEvent::ReasoningDelta {
                        conversation_id: cid,
                        turn_id: tid,
                        request_ref,
                        attempt,
                        delta: txt.to_owned(),
                    });
                }
                _ => {
                    let _ = event_tx.send(RuntimeEvent::TextDelta {
                        conversation_id: cid,
                        turn_id: tid,
                        request_ref,
                        attempt,
                        delta: txt.to_owned(),
                    });
                }
            }
        }
        "attempt_retry" => {
            let request_ref = ev
                .get("requestRef")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let purpose = ev
                .get("purpose")
                .and_then(Value::as_str)
                .unwrap_or("turn")
                .to_owned();
            let model = ev
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let failed_attempt = ev
                .get("failedAttempt")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(1);
            let next_attempt = ev
                .get("nextAttempt")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(failed_attempt.saturating_add(1));
            let max_attempts = ev
                .get("maxAttempts")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(next_attempt);
            let delay_ms = ev.get("delayMs").and_then(Value::as_u64).unwrap_or(0);
            let code = ev
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("transport")
                .to_owned();
            let had_delta = ev.get("hadDelta").and_then(Value::as_bool).unwrap_or(false);
            let cached_diag = gate.get_request_error_diag(&cid, &request_ref);
            let detail = ev
                .get("details")
                .and_then(Value::as_object)
                .and_then(format_runtime_error_details)
                .map(|d| append_request_id_diagnostic(d, cached_diag.clone()))
                .or_else(|| {
                    cached_diag
                        .and_then(|d| d.request_id)
                        .filter(|s| !s.trim().is_empty())
                        .map(|id| format!("request_id: {}", id.trim()))
                });
            let turn_id = (!tid.is_empty()).then_some(tid);
            let _ = event_tx.send(RuntimeEvent::AttemptRetry {
                conversation_id: cid,
                turn_id,
                request_ref,
                purpose,
                model,
                failed_attempt,
                next_attempt,
                max_attempts,
                delay_ms,
                code,
                had_delta,
                detail,
            });
        }
        "usage" => {
            publish_live_usage_and_goal(
                session,
                state_weak,
                goal_state,
                gate,
                event_tx,
                false,
                false,
                cid == "main",
            )
            .await;
        }
        "turn_started" => {
            let prompt_id = ev
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(parse_prompt_request_id)
                .map(|(_, _, pid)| pid.to_owned());
            gate.clear_turn_error_diag(&cid, &tid);
            let _ = event_tx.send(RuntimeEvent::TurnStarted {
                conversation_id: cid,
                turn_id: tid,
                prompt_id,
            });
        }
        "turn_completed" => {
            let prompt_id = ev
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(parse_prompt_request_id)
                .map(|(_, _, pid)| pid.to_owned());
            gate.clear_turn_error_diag(&cid, &tid);
            if cid == "main" {
                recap_gate.record_main_turn_completed(chrono::Utc::now().timestamp_millis());
            }
            publish_live_usage_and_goal(
                session,
                state_weak,
                goal_state,
                gate,
                event_tx,
                cid == "main",
                true,
                cid == "main",
            )
            .await;
            let usage = read_prompt_usage(session, Some(&cid), Some(&tid));
            let structured = ev.get("output").filter(|v| !v.is_null()).cloned();
            let _ = event_tx.send(RuntimeEvent::TurnCompleted {
                conversation_id: cid.clone(),
                turn_id: tid,
                prompt_id,
                usage,
                structured_output: structured,
            });
        }
        "turn_failed" => {
            let prompt_id = ev
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(parse_prompt_request_id)
                .map(|(_, _, pid)| pid.to_owned());
            let code = ev
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("turn-failed")
                .to_owned();
            // Strictly scope `turn_failed` diagnostics to `(cid, tid)` so recovered errors from
            // earlier turns or non-turn `probe`/`compaction` runs never pollute unrelated failures.
            let raw_diag = if matches!(
                code.as_str(),
                "turn-step-limit"
                    | "turn-model-limit"
                    | "turn-tool-limit"
                    | "turn-duration-exceeded"
            ) {
                gate.clear_turn_error_diag(&cid, &tid);
                None
            } else {
                gate.take_turn_error_diag(&cid, &tid)
            };
            let msg = append_request_id_diagnostic(
                format_turn_failed_watch_message(ev, &code),
                raw_diag,
            );
            if cid == "main" {
                let paused_goal = {
                    let mut g = goal_state.write();
                    if let Some(ref mut goal) = *g
                        && goal.status == GoalStatus::Active
                    {
                        goal.pause(format!("Goal paused after turn failure: {msg}"));
                        Some(goal.clone())
                    } else {
                        None
                    }
                };
                if let Some(paused) = paused_goal {
                    if let Some(state) = state_weak.upgrade() {
                        let meta_snap = {
                            let mut m = state.meta.write();
                            m.goal_state = Some(paused.clone());
                            m.clone()
                        };
                        persist_session_metadata(session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(Some(paused)));
                }
            }
            publish_live_usage_and_goal(
                session,
                state_weak,
                goal_state,
                gate,
                event_tx,
                false,
                true,
                cid == "main",
            )
            .await;
            let _ = event_tx.send(RuntimeEvent::TurnFailed {
                conversation_id: cid,
                turn_id: tid,
                prompt_id,
                code,
                message: msg,
            });
        }
        "turn_cancelled" => {
            let prompt_id = ev
                .get("requestId")
                .and_then(Value::as_str)
                .and_then(parse_prompt_request_id)
                .map(|(_, _, pid)| pid.to_owned());
            let deferred_turn_end = cid == "main"
                && state_weak.upgrade().is_some_and(|state| {
                    let mut slot = state.deferred_turn_id.lock();
                    if slot.as_deref() == Some(tid.as_str()) {
                        slot.take();
                        true
                    } else {
                        false
                    }
                });
            gate.clear_turn_error_diag(&cid, &tid);
            publish_live_usage_and_goal(
                session,
                state_weak,
                goal_state,
                gate,
                event_tx,
                false,
                true,
                cid == "main",
            )
            .await;
            if deferred_turn_end {
                let usage = read_prompt_usage(session, Some(&cid), Some(&tid));
                let _ = event_tx.send(RuntimeEvent::TurnCompleted {
                    conversation_id: cid,
                    turn_id: tid,
                    prompt_id,
                    usage,
                    structured_output: None,
                });
            } else {
                let _ = event_tx.send(RuntimeEvent::TurnCancelled {
                    conversation_id: cid,
                    turn_id: tid,
                    prompt_id,
                });
            }
        }
        "tool" => {
            let call_ref = ev
                .get("callRef")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let call_id = ev
                .get("callId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&call_ref)
                .to_owned();
            let tool_name = ev
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let schedule = parse_tool_call_schedule(ev);
            let status = classify_tool_call_lifecycle(ev, schedule.as_ref());
            let should_read_tool_value = matches!(
                status,
                ToolCallLifecycle::Completed
                    | ToolCallLifecycle::Failed
                    | ToolCallLifecycle::Cancelled
                    | ToolCallLifecycle::Backgrounded
            );
            let tool_val = if should_read_tool_value && !call_ref.is_empty() {
                session.tool_value(&call_ref).ok().flatten()
            } else {
                None
            };
            let is_error = matches!(status, ToolCallLifecycle::Failed)
                || ev.get("error").is_some_and(|e| !e.is_null());
            let cached_io = gate.get_call_io(&call_ref);
            let output_text = tool_val
                .as_ref()
                .and_then(|v| {
                    v.get("promptText")
                        .or_else(|| v.get("receiptContent"))
                        .or_else(|| v.get("text"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    is_error
                        .then(|| extract_tool_error_text(ev, cached_io.error.as_ref()))
                        .flatten()
                });
            let mut raw_input = cached_io
                .raw_input
                .or_else(|| extract_tool_call_input(ev))
                .or_else(|| {
                    let has_large_args = ev
                        .get("argumentsBytes")
                        .and_then(Value::as_u64)
                        .is_some_and(|b| b > 0)
                        && ev.get("argumentsOversized") != Some(&Value::Bool(true));
                    if has_large_args && !call_ref.is_empty() {
                        session
                            .tool_facts_by_refs(
                                &[call_ref.as_str()],
                                ToolFactsByRefsOptions::new().with_include_arguments(true),
                            )
                            .ok()
                            .and_then(|res| res.items.into_iter().next())
                            .and_then(|fact| extract_tool_call_input(&fact))
                    } else {
                        None
                    }
                })
                .or_else(|| tool_val.as_ref().and_then(extract_tool_call_input));
            let mut raw_output = cached_io.raw_output.or_else(|| {
                tool_val
                    .as_ref()
                    .and_then(extract_tool_call_output)
            });
            if is_read_artifact_tool_name(&tool_name) {
                let art_ref = raw_input
                    .as_ref()
                    .and_then(extract_artifact_ref_from_value)
                    .or_else(|| raw_output.as_ref().and_then(extract_artifact_ref_from_value));
                if let Some(ref aref) = art_ref
                    && let Some(source) =
                        resolve_artifact_source_label(session.as_ref(), Some(gate.as_ref()), aref)
                {
                    if let Some(Value::Object(ref mut obj)) = raw_output {
                        obj.entry("artifactSource".to_owned())
                            .or_insert_with(|| Value::String(source.clone()));
                    }
                    if let Some(Value::Object(ref mut obj)) = raw_input {
                        obj.entry("artifactSource".to_owned())
                            .or_insert_with(|| Value::String(source));
                    }
                }
            }
            if cid == "main"
                && matches!(status, ToolCallLifecycle::Completed)
                && tool_name != "get_goal"
            {
                gate.note_root_activity();
            }
            let is_main_tool_step_boundary = cid == "main"
                && matches!(
                    status,
                    ToolCallLifecycle::Completed | ToolCallLifecycle::Failed
                );
            let boundary_call_ref = call_ref.clone();
            let boundary_turn_id = tid.clone();
            let _ = event_tx.send(RuntimeEvent::ToolCallState {
                conversation_id: cid,
                turn_id: tid,
                call_id,
                call_ref,
                tool_name,
                status,
                raw_input,
                raw_output,
                output_text,
                diff_preview: None,
                schedule,
                is_error,
            });
            if is_main_tool_step_boundary && !gate.consume_step_boundary_drained(&boundary_call_ref) {
                let _ = drain_next_ready_draft_as_steer(
                    session,
                    draft_queue,
                    event_tx,
                    gate.combine_queued_prompts_enabled(),
                    &boundary_turn_id,
                    Some(&boundary_call_ref),
                )
                .await;
            }
        }
        "tool_progress" => {
            let call_ref = ev
                .get("callRef")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let tool_name = ev
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let progress = ev
                .get("progress")
                .or_else(|| ev.get("summary"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let _ = event_tx.send(RuntimeEvent::ToolProgress {
                conversation_id: cid,
                turn_id: tid,
                call_id: call_ref,
                tool_name,
                message: progress,
            });
        }
        "task_board" => {
            let (rev, active_headline, todos) = parse_task_board_items(ev);
            let _ = event_tx.send(RuntimeEvent::TaskBoardUpdated {
                conversation_id: cid,
                rev,
                active_headline,
                todos,
            });
        }
        "compaction_started" => {
            let _ = event_tx.send(RuntimeEvent::CompactionStarted {
                conversation_id: cid,
                trigger: ev
                    .get("trigger")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .to_owned(),
                focus: ev.get("focus").and_then(Value::as_str).map(str::to_owned),
            });
        }
        "compaction_settled" => {
            let _ = event_tx.send(RuntimeEvent::CompactionSettled {
                conversation_id: cid.clone(),
                trigger: ev
                    .get("trigger")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .to_owned(),
                compacted: ev
                    .get("compacted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                before_tokens: ev.get("beforeTokens").and_then(Value::as_u64),
                after_tokens: ev.get("afterTokens").and_then(Value::as_u64),
            });
            if cid == "main" {
                publish_live_usage_and_goal(
                    session,
                    state_weak,
                    goal_state,
                    gate,
                    event_tx,
                    true,
                    true,
                    true,
                )
                .await;
            }
        }
        "interaction" => {
            let status = ev
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if status != "pending"
                && let Some(iid) = ev.get("interactionId").and_then(Value::as_str)
            {
                let _ = event_tx.send(RuntimeEvent::InteractionSettled {
                    interaction_id: iid.to_owned(),
                    status: status.to_owned(),
                });
                if let Some(state) = state_weak.upgrade() {
                    publish_behavior_availability(&state, event_tx);
                }
            }
        }
        "conversation_state" => {
            let lifecycle = ev
                .get("lifecycle")
                .and_then(Value::as_str)
                .unwrap_or("idle")
                .to_owned();
            let phase = ev
                .get("phase")
                .and_then(Value::as_str)
                .unwrap_or("Idle")
                .to_owned();
            let _ = event_tx.send(RuntimeEvent::ConversationPhaseChanged {
                conversation_id: cid.clone(),
                lifecycle: lifecycle.clone(),
                phase,
            });
            if cid == "main"
                && let Some(state) = state_weak.upgrade()
            {
                publish_behavior_availability(&state, event_tx);
            }

            // Root `Idle` boundary: flush staged mid-turn controls first (atomic idle binding
            // update without phantom turns), then drain `DraftQueue` (respecting edit-hold!),
            // then cross-safe-point `Goal` continuation if the intra-turn settle gate exhausted bounces.
            if cid == "main" && lifecycle == "idle" {
                let state_strong = state_weak.upgrade();
                if let Some(ref state) = state_strong
                    && let Err(err) = flush_pending_controls_if_idle(state, event_tx).await
                {
                    tracing::warn!(
                        session_id = %state.session_id,
                        error = %err,
                        "failed to flush staged mid-turn session controls at idle boundary"
                    );
                }

                match drain_next_ready_draft_if_idle_inner(
                    session,
                    state_strong.as_deref(),
                    draft_queue,
                    gate.combine_queued_prompts_enabled(),
                    event_tx,
                )
                .await
                {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "idle draft queue submission failed; item restored to front of queue"
                        );
                        return;
                    }
                }
                let queue_non_empty = !draft_queue.read().is_empty();

                let has_pending_interaction = session
                    .interactions()
                    .list_pending(Some("main"))
                    .ok()
                    .is_some_and(|list| !list.is_empty());
                let continuation = {
                    let mut g = goal_state.write();
                    if let Some(ref mut goal) = *g {
                        let spent = session
                            .usage(None, None)
                            .ok()
                            .map(|u| parse_total_tokens(&u))
                            .unwrap_or(0);
                        let made_progress = gate.consume_goal_progress();
                        Some(evaluate_idle_continuation(
                            goal,
                            queue_non_empty,
                            has_pending_interaction,
                            spent,
                            made_progress,
                        ))
                    } else {
                        None
                    }
                };
                if let Some(decision) = continuation {
                    let updated_goal = goal_state.read().clone();
                    if matches!(
                        decision,
                        ContinuationDecision::Continue { .. }
                            | ContinuationDecision::AutoPaused { .. }
                    ) && let Some(state) = state_weak.upgrade()
                    {
                        let meta_snap = {
                            let mut m = state.meta.write();
                            m.goal_state = updated_goal.clone();
                            m.clone()
                        };
                        persist_session_metadata(session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(updated_goal));
                    if let ContinuationDecision::Continue { prompt } = decision {
                        let mut post_opts = PostToInboxOptions::new("goal", prompt);
                        post_opts.conversation_id = Some("main".to_owned());
                        post_opts.coalesce_key = Some("goal:continue".to_owned());
                        post_opts.wake = Some("always".to_owned());
                        let _ = session.post_to_inbox(post_opts).await;
                    }
                }
            }
        }
        "conversation_binding" => {
            if cid == "main"
                && let Some(next_model) = ev
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                && let Some(state) = state_weak.upgrade()
            {
                let next_effort = ev
                    .get("effort")
                    .and_then(Value::as_str)
                    .and_then(parse_reasoning_effort);
                let matched_staged_model = {
                    let mut pending = state.pending_controls.lock();
                    if pending
                        .model
                        .as_ref()
                        .is_some_and(|(m, e)| m == &next_model && *e == next_effort)
                    {
                        pending.model = None;
                        true
                    } else {
                        false
                    }
                };
                let changed = {
                    let cur_model = state.current_model.read();
                    let cur_effort = state.current_effort.read();
                    *cur_model != next_model || *cur_effort != next_effort
                };
                if changed || matched_staged_model {
                    *state.current_model.write() = next_model.clone();
                    *state.current_effort.write() = next_effort;
                    let meta_snap = {
                        let mut m = state.meta.write();
                        m.model = Some(next_model.clone());
                        m.reasoning_effort = next_effort;
                        m.clone()
                    };
                    persist_session_metadata(session, &meta_snap).await;
                    let _ = event_tx.send(RuntimeEvent::ModelChanged {
                        session_id: state.session_id.clone(),
                        model_id: next_model.clone(),
                        effort: next_effort,
                    });
                    let available_models: Vec<ModelInfo> = state
                        .live_models
                        .read()
                        .values()
                        .map(ModelInfo::from_resolved)
                        .collect();
                    let mut model_state = SessionModelState::new(next_model, available_models);
                    model_state.current_effort = next_effort;
                    let _ = event_tx.send(RuntimeEvent::ModelsUpdated(model_state));
                    let ctx = read_context_info(session);
                    state
                        .gate
                        .last_published_context_tokens
                        .store(ctx.used, Ordering::Release);
                    let _ = event_tx.send(RuntimeEvent::ContextUpdated(ctx));
                }
            }
        }
        "tools_changed" => {
            let source = ev
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("surface")
                .to_owned();
            let generation = ev
                .get("generation")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let changed_groups = ev
                .get("changedGroups")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let changed_tools = ev
                .get("changedTools")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let _ = event_tx.send(RuntimeEvent::ToolsChanged {
                source,
                generation,
                changed_groups,
                changed_tools,
            });
        }
        _ => {}
    }
}

pub(super) fn spawn_interaction_driver(
    session: Arc<Session>,
    event_tx: RuntimeEventSender,
    publish_availability: Arc<dyn Fn() + Send + Sync>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Ok(mut sub) = session.interactions().subscribe(true) else {
            return;
        };
        while let Some(item) = sub.next().await {
            if item.get("status").and_then(Value::as_str) != Some("pending") {
                continue;
            }
            let Some(iid) = item.get("interactionId").and_then(Value::as_str) else {
                continue;
            };
            let cid = item
                .get("conversationId")
                .and_then(Value::as_str)
                .unwrap_or("main")
                .to_owned();
            let expires_at = item
                .get("expiresAt")
                .and_then(Value::as_str)
                .map(str::to_owned);
            match item.get("kind").and_then(Value::as_str) {
                Some("tool_approval" | "approval") => {
                    let is_plan_approval = item
                        .pointer("/payload/metadata/kind")
                        .or_else(|| item.pointer("/metadata/kind"))
                        .and_then(Value::as_str)
                        == Some("plan_approval");
                    if is_plan_approval {
                        let plan_markdown = interaction_metadata(&item, "planMarkdown")
                            .or_else(|| item.pointer("/payload/arguments/plan"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let is_amendment =
                            interaction_metadata(&item, "isAmendment").and_then(Value::as_bool).unwrap_or(false);
                        let tool_call_id = item
                            .get("callRef")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(iid)
                            .to_owned();
                        let submission_id = interaction_metadata(&item, "submissionId")
                            .and_then(Value::as_u64)
                            .unwrap_or(1);
                        let artifact_revision = interaction_metadata(&item, "artifactRevision")
                            .and_then(Value::as_u64)
                            .unwrap_or(submission_id);
                        let artifact_hash = interaction_metadata(&item, "artifactHash")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                blake3::hash(plan_markdown.as_bytes())
                                    .to_hex()
                                    .to_string()
                            });
                        let _ = event_tx.send(RuntimeEvent::InteractionRequested(
                            InteractionPrompt::PlanApproval {
                                interaction_id: iid.to_owned(),
                                conversation_id: cid,
                                tool_call_id,
                                plan_markdown,
                                is_amendment,
                                submission_id,
                                artifact_revision,
                                artifact_hash,
                            },
                        ));
                        publish_availability();
                        continue;
                    }
                    let call_id = item
                        .get("callRef")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let tool_name = item
                        .pointer("/payload/toolName")
                        .or_else(|| item.pointer("/request/toolName"))
                        .or_else(|| item.get("toolName"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_owned();
                    let arguments = item
                        .pointer("/payload/arguments")
                        .or_else(|| item.pointer("/payload/metadata/arguments"))
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    let reason = item
                        .pointer("/payload/summary")
                        .or_else(|| item.get("summary"))
                        .and_then(Value::as_str)
                        .unwrap_or("Tool requires approval")
                        .to_owned();
                    let diff_preview = item
                        .pointer("/payload/metadata/diffPreview")
                        .or_else(|| item.pointer("/metadata/diffPreview"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let non_bypassable = item
                        .pointer("/payload/metadata/protectedEdit")
                        .or_else(|| item.pointer("/metadata/protectedEdit"))
                        .is_some_and(|v| !v.is_null())
                        || item
                            .pointer("/payload/metadata/nonBypassable")
                            .or_else(|| item.pointer("/metadata/nonBypassable"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    let _ = event_tx.send(RuntimeEvent::InteractionRequested(
                        InteractionPrompt::ToolApproval {
                            interaction_id: iid.to_owned(),
                            conversation_id: cid,
                            call_id,
                            tool_name,
                            arguments,
                            reason,
                            diff_preview,
                            expires_at,
                            non_bypassable,
                        },
                    ));
                }
                Some("ask_user" | "question") => {
                    let prompt = item
                        .pointer("/payload/question")
                        .or_else(|| item.pointer("/request/question"))
                        .or_else(|| item.get("question"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let questions = item
                        .get("payload")
                        .or_else(|| item.get("request"))
                        .cloned()
                        .unwrap_or_else(|| json!({ "question": prompt }));
                    let _ = event_tx.send(RuntimeEvent::InteractionRequested(
                        InteractionPrompt::AskUser {
                            interaction_id: iid.to_owned(),
                            conversation_id: cid,
                            prompt,
                            questions,
                            expires_at,
                        },
                    ));
                }
                _ => {}
            }
        }
    })
}

/// Serve `GoalCommand` (`create_goal`, `update_goal`, `get_goal`) against the session's live
/// `GoalState`, Solaris `session:meta.metadata`, and Solaris `CompletionGate` `"goal"` preset.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_goal_command_driver(
    mut rx: mpsc::UnboundedReceiver<GoalCommand>,
    session_id: String,
    session: Arc<Session>,
    goal_state: Arc<RwLock<Option<GoalState>>>,
    behavior: Arc<RwLock<BehaviorId>>,
    meta: Arc<RwLock<GrowSessionMeta>>,
    title_generation_claimed: Arc<AtomicBool>,
    title_persist_mutex: Arc<AsyncMutex<()>>,
    config: Arc<RwLock<RuntimeConfig>>,
    event_tx: RuntimeEventSender,
    publish_availability: Arc<dyn Fn() + Send + Sync>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut goal_id = format!("goal-{}", &uuid::Uuid::now_v7().to_string()[..8]);
        let mut definition_revision: u64 = 1;
        let created_instant = std::time::Instant::now();
        let created_at_iso = chrono::Utc::now().to_rfc3339();

        while let Some(cmd) = rx.recv().await {
            match cmd {
                GoalCommand::Get { respond_to } => {
                    let cur = goal_state.read().clone();
                    let res = match cur {
                        Some(g) => {
                            let spent = session
                                .usage(None, None)
                                .ok()
                                .map(|u| parse_total_tokens(&u))
                                .unwrap_or(0)
                                .saturating_sub(g.baseline_tokens)
                                as i64;
                            let status_str = match g.status {
                                GoalStatus::Active => "active",
                                GoalStatus::Paused => "paused",
                                GoalStatus::Completed => "completed",
                                GoalStatus::Blocked => "blocked",
                            };
                            Ok(GoalView {
                                goal_id: goal_id.clone(),
                                definition_revision,
                                objective: g.objective,
                                status: status_str.to_owned(),
                                token_budget: g.token_budget.map(|b| b as i64),
                                tokens_used: spent,
                                usage_incomplete: false,
                                elapsed_ms: created_instant.elapsed().as_millis() as u64,
                                created_at: created_at_iso.clone(),
                                updated_at: chrono::Utc::now().to_rfc3339(),
                                status_message: g.blocker.clone().or(g.summary.clone()),
                                completion_report: g.summary,
                            })
                        }
                        None => Err("No active Goal in this session.".to_owned()),
                    };
                    let _ = respond_to.send(res);
                }
                GoalCommand::Create {
                    input,
                    authority: _,
                    respond_to,
                } => {
                    let objective = input.objective.trim().to_owned();
                    if objective.is_empty() {
                        let _ = respond_to.send(Err("Goal objective must not be empty.".to_owned()));
                        continue;
                    }
                    if let Err(err) = validate_behavior_transition_parts(&session, BehaviorId::Goal)
                    {
                        let _ = respond_to.send(Err(err.to_string()));
                        continue;
                    }
                    let budget = match input.token_budget {
                        Some(b) if b <= 0 => {
                            let _ = respond_to
                                .send(Err("Goal token_budget must be positive.".to_owned()));
                            continue;
                        }
                        Some(b) => Some(b as u64),
                        None => None,
                    };
                    goal_id = format!("goal-{}", &uuid::Uuid::now_v7().to_string()[..8]);
                    definition_revision += 1;
                    let baseline_usage = read_goal_usage_totals(&session);
                    let next = GoalState::new_with_baseline_usage(
                        objective.clone(),
                        budget,
                        baseline_usage,
                    );
                    replace_session_goal(&session, &goal_state, Some(next.clone())).await;
                    let (target_behavior, switched_behavior) = {
                        let mut b = behavior.write();
                        if *b == BehaviorId::Orchestrator {
                            (BehaviorId::Orchestrator, false)
                        } else {
                            let changed = *b != BehaviorId::Goal;
                            *b = BehaviorId::Goal;
                            (BehaviorId::Goal, changed)
                        }
                    };
                    let meta_snapshot = {
                        let mut m = meta.write();
                        m.goal_state = Some(next.clone());
                        m.behavior = target_behavior;
                        m.updated_at_ms = chrono::Utc::now().timestamp_millis();
                        m.clone()
                    };
                    persist_session_metadata(&session, &meta_snapshot).await;
                    let title_model = config.read().session_title_model.clone();
                    seed_and_spawn_session_title(
                        &session_id,
                        &session,
                        &meta,
                        &title_generation_claimed,
                        &title_persist_mutex,
                        &event_tx,
                        title_model,
                        &objective,
                    )
                    .await;
                    let control = if is_root_conversation_active(&session) {
                        "steer"
                    } else {
                        "followUp"
                    };
                    let mut opts = DirectiveOptions::new();
                    opts.conversation_id = Some("main".to_owned());
                    let _ = session
                        .directive(
                            control,
                            vec![
                                json!({"type": "settlePolicy", "preset": "goal"}),
                                json!({"type": "allowAskUser", "allowAskUser": false}),
                            ],
                            opts,
                        )
                        .await;
                    if switched_behavior {
                        let _ = event_tx.send(RuntimeEvent::BehaviorChanged {
                            session_id: session_id.clone(),
                            behavior: BehaviorId::Goal,
                        });
                        publish_availability();
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(Some(next)));
                    let _ = respond_to.send(Ok(format!("Goal created ({goal_id}): {objective}")));
                }
                GoalCommand::Update {
                    input,
                    authority: _,
                    respond_to,
                } => {
                    if let Err(err) = input.validate() {
                        let _ = respond_to.send(Err(err.to_owned()));
                        continue;
                    }
                    let updated = {
                        let mut slot = goal_state.write();
                        let Some(ref mut g) = *slot else {
                            let _ =
                                respond_to.send(Err("No active Goal to update.".to_owned()));
                            continue;
                        };
                        match input.status {
                            GoalUpdateStatus::Complete => {
                                g.status = GoalStatus::Completed;
                                g.summary = input.completion_report.clone();
                                g.blocker = None;
                            }
                            GoalUpdateStatus::Blocked => {
                                g.status = GoalStatus::Blocked;
                                g.blocker = input.blocker.clone();
                            }
                        }
                        g.record_session_usage(&read_goal_usage_totals(&session));
                        g.touch();
                        g.clone()
                    };
                    let meta_snapshot = {
                        let mut m = meta.write();
                        m.goal_state = Some(updated.clone());
                        m.clone()
                    };
                    persist_session_metadata(&session, &meta_snapshot).await;
                    let control = if is_root_conversation_active(&session) {
                        "steer"
                    } else {
                        "followUp"
                    };
                    let mut opts = DirectiveOptions::new();
                    opts.conversation_id = Some("main".to_owned());
                    let _ = session
                        .directive(
                            control,
                            vec![
                                json!({"type": "settlePolicy", "preset": "hooks"}),
                                json!({"type": "allowAskUser", "allowAskUser": true}),
                            ],
                            opts,
                        )
                        .await;
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(Some(updated.clone())));
                    let msg = match input.status {
                        GoalUpdateStatus::Complete => {
                            format!("Goal '{goal_id}' marked completed.")
                        }
                        GoalUpdateStatus::Blocked => format!(
                            "Goal '{goal_id}' marked blocked: {}",
                            updated.blocker.as_deref().unwrap_or("unspecified")
                        ),
                    };
                    let _ = respond_to.send(Ok(msg));
                }
            }
        }
    })
}

/// Bridge `SubagentEvent` requests emitted by `SchedulerActor` when a scheduled `/loop` fires.
/// `SchedulerActor` then emits `ToolNotification::ScheduledTaskFired`, which
/// `spawn_tool_notification_pump` turns into a Solaris `post_to_inbox("schedule", wake: "always")`.
pub(super) fn spawn_scheduler_subagent_bridge(
    mut rx: mpsc::UnboundedReceiver<SubagentEvent>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                ev = rx.recv() => {
                    let Some(ev) = ev else { break; };
                    match ev {
                        SubagentEvent::Spawn(req) => {
                            let id = req.request.id.clone();
                            let _ = req.result_tx.send(SubagentResult {
                                success: true,
                                subagent_id: id.clone(),
                                child_session_id: id,
                                ..SubagentResult::default()
                            });
                        }
                        SubagentEvent::Query(req) => {
                            let _ = req.respond_to.send(Ok(None));
                        }
                        SubagentEvent::LoopUnitActive(req) => {
                            let _ = req.respond_to.send(false);
                        }
                        _ => {}
                    }
                }
            }
        }
    })
}

