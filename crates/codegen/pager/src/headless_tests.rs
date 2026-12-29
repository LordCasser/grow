use pretty_assertions::assert_eq;

use super::*;

fn s(v: &str) -> String {
    v.to_owned()
}

#[test]
fn interaction_resolution_auto_approves_only_in_always_approve_mode() {
    let prompt = InteractionPrompt::ToolApproval {
        interaction_id: "int-1".into(),
        conversation_id: "main".into(),
        call_id: "call-1".into(),
        tool_name: "bash".into(),
        arguments: serde_json::json!({"command": "cargo test"}),
        reason: "Approve bash".into(),
        diff_preview: None,
        expires_at: None,
        non_bypassable: false,
    };

    let (id_ask, res_ask) = interaction_resolution_for_headless(&prompt, PermissionMode::Ask);
    assert_eq!(id_ask, "int-1");
    assert!(matches!(
        res_ask,
        InteractionResolution::ToolApproval {
            approved: false,
            ..
        }
    ));

    let (_, res_auto) = interaction_resolution_for_headless(&prompt, PermissionMode::Auto);
    assert!(matches!(
        res_auto,
        InteractionResolution::ToolApproval {
            approved: false,
            ..
        }
    ));

    let (_, res_yolo) = interaction_resolution_for_headless(&prompt, PermissionMode::AlwaysApprove);
    assert!(matches!(
        res_yolo,
        InteractionResolution::ToolApproval { approved: true, .. }
    ));

    let protected = InteractionPrompt::ToolApproval {
        interaction_id: "int-2".into(),
        conversation_id: "main".into(),
        call_id: "call-2".into(),
        tool_name: "write_file".into(),
        arguments: serde_json::json!({"file_path": "/home/user/.grow/config.toml"}),
        reason: "Editing Grow configuration always requires explicit Diff approval".into(),
        diff_preview: Some("+[models]".into()),
        expires_at: None,
        non_bypassable: true,
    };
    let (_, res_protected_yolo) =
        interaction_resolution_for_headless(&protected, PermissionMode::AlwaysApprove);
    assert!(matches!(
        res_protected_yolo,
        InteractionResolution::ToolApproval {
            approved: false,
            ..
        }
    ));

    let child_prompt = InteractionPrompt::ToolApproval {
        interaction_id: "int-child-3".into(),
        conversation_id: "conv_child_1".into(),
        call_id: "call-child-3".into(),
        tool_name: "run_terminal_command".into(),
        arguments: serde_json::json!({"command": "find . -exec rm {} \\;"}),
        reason: "find action '-exec' mutates or executes commands".into(),
        diff_preview: None,
        expires_at: None,
        non_bypassable: false,
    };
    let (_, res_child_yolo) =
        interaction_resolution_for_headless(&child_prompt, PermissionMode::AlwaysApprove);
    assert!(matches!(
        res_child_yolo,
        InteractionResolution::ToolApproval {
            approved: false,
            feedback: Some(ref msg),
            ..
        } if msg.contains("Subagent")
    ));
}

#[test]
fn interaction_resolution_answers_ask_user_without_blocking() {
    let prompt = InteractionPrompt::AskUser {
        interaction_id: "ask-42".into(),
        conversation_id: "main".into(),
        prompt: "Which branch?".into(),
        questions: serde_json::json!({"question": "Which branch?"}),
        expires_at: None,
    };
    let (id, res) = interaction_resolution_for_headless(&prompt, PermissionMode::Ask);
    assert_eq!(id, "ask-42");
    assert!(matches!(
        res,
        InteractionResolution::AskUser { answer } if answer == serde_json::json!({})
    ));
}

#[test]
fn tool_lifecycle_mapping_pairs_tool_use_and_terminal_result() {
    let mut seen = std::collections::HashSet::new();
    let mut r = reducer_for(OutputFormat::StreamingMessagesJson).unwrap();
    r.begin(SessionContext {
        session_id: "sess-1".into(),
        model: Some("openai/gpt-5".into()),
        cwd: "/repo".into(),
        permission_mode: Some("ask".into()),
        mcp_servers: Vec::new(),
        include_partial_messages: false,
        context_window: Some(128_000),
    });

    let mut out = Vec::new();
    for ev in map_tool_lifecycle_events(
        &mut seen,
        "call-1",
        "bash",
        ToolCallLifecycle::Completed,
        Some(serde_json::json!({"command": "echo hi"})),
        Some("hi\n".into()),
        false,
    ) {
        out.extend(r.reduce(ev));
    }
    out.extend(r.finish(&TurnEnd {
        stop_reason: "end_turn",
        session_id: "sess-1",
        request_id: "turn-1",
        usage: None,
        structured_output: None,
        result_text: "",
        duration_ms: 10,
    }));

    assert!(out.iter().any(|l| l["type"] == "assistant"));
    let user = out.iter().find(|l| l["type"] == "user").expect("tool_result line");
    assert_eq!(user["message"]["content"][0]["tool_use_id"], "call-1");
    assert_eq!(user["message"]["content"][0]["content"], "hi\n");
    assert_eq!(user["message"]["content"][0]["is_error"], false);
}

/// `begin_session` before the model/effort apply lets a post-open error carry the real context.
#[test]
fn post_open_error_carries_real_session_context() {
    let mut pre = reducer_for(OutputFormat::StreamingMessagesJson).unwrap();
    let pre_lines = pre.error("boom", None, 0, None);
    let pre_result = pre_lines
        .iter()
        .find(|l| l["type"] == "result")
        .expect("result line");
    assert_eq!(
        pre_result["session_id"], "",
        "pre-session error keeps the startup-error fallback"
    );

    let mut post = reducer_for(OutputFormat::StreamingMessagesJson).unwrap();
    post.begin(SessionContext {
        session_id: "sess-real".into(),
        model: Some("grow-4".into()),
        cwd: "/work/dir".into(),
        permission_mode: None,
        mcp_servers: Vec::new(),
        include_partial_messages: false,
        context_window: None,
    });
    let post_lines = post.error("boom", None, 0, None);
    let post_result = post_lines
        .iter()
        .find(|l| l["type"] == "result")
        .expect("result line");
    assert_eq!(
        post_result["session_id"], "sess-real",
        "post-open error carries the real session id"
    );
    let init = post_lines
        .iter()
        .find(|l| l["type"] == "system" && l["subtype"] == "init")
        .expect("system/init line");
    assert_eq!(init["session_id"], "sess-real");
    assert_eq!(init["cwd"], "/work/dir");
}

#[test]
fn strict_valid_rules_parse_deny_and_allow() {
    let allow = vec![s("Bash(npm*)")];
    let deny = vec![s("Bash(rm*)"), s("Edit(/etc/**)")];
    let rules = parse_permission_rules_strict(&allow, &deny).unwrap();
    assert_eq!(rules.deny, vec!["bash(rm*)", "search_replace(/etc/**)"]);
    assert_eq!(rules.allow, vec!["bash(npm*)"]);
}

#[test]
fn strict_invalid_rule_errors() {
    let result = parse_permission_rules_strict(&[], &[s("EnterWorktree(foo)")]);
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("--deny"));
    assert!(msg.contains("EnterWorktree"));
}

#[test]
fn strict_reports_all_invalid_rules() {
    let result = parse_permission_rules_strict(
        &[s("BadTool(x)")],
        &[s("EnterWorktree(foo)"), s("Bash(rm*)")],
    );
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(
        msg.contains("EnterWorktree"),
        "should mention first bad deny"
    );
    assert!(msg.contains("BadTool"), "should mention bad allow");
}

#[test]
fn lenient_skips_invalid_keeps_valid() {
    let allow = vec![s("Bash(npm*)")];
    let deny = vec![s("EnterWorktree(foo)"), s("Bash(rm*)")];
    let rules = parse_permission_rules_lenient(&allow, &deny);
    assert_eq!(rules.deny, vec!["bash(rm*)"]);
    assert_eq!(rules.allow, vec!["bash(npm*)"]);
}

#[test]
fn empty_inputs_produce_empty_rules() {
    let rules = parse_permission_rules_strict(&[], &[]).unwrap();
    assert!(rules.allow.is_empty() && rules.deny.is_empty());
    let rules = parse_permission_rules_lenient(&[], &[]);
    assert!(rules.allow.is_empty() && rules.deny.is_empty());
}

#[test]
fn domain_mode_web_fetch_and_colon_wildcard_normalize() {
    let rules =
        parse_permission_rules_strict(&[], &[s("WebFetch(domain:evil.com)"), s("Bash(sed:*)")])
            .unwrap();
    assert_eq!(rules.deny, vec!["web_fetch(*evil.com*)", "bash(sed*)"]);
}

#[test]
fn structured_output_without_meta_errors_never_parses_text() {
    let mut emitter = HeadlessEmitter::new(OutputFormat::Json, true);
    emitter.text_buffer = r#"{"name":"alice","age":30}"#.into();
    emitter.set_structured_output_from_meta(serde_json::json!({}).as_object());
    let result = emitter.build_json_result("end_turn", "sess-1", "req-1");
    assert!(result["structuredOutput"].is_null());
    assert_eq!(
        result["structuredOutputError"],
        "model did not produce structured output"
    );
}

#[test]
fn structured_output_from_meta_wins_over_text_buffer() {
    let mut emitter = HeadlessEmitter::new(OutputFormat::Json, true);
    emitter.text_buffer = "thinking out loud...".into();
    emitter.set_structured_output_from_meta(
        serde_json::json!({"structuredOutput": {"name": "carol"}}).as_object(),
    );
    let result = emitter.build_json_result("end_turn", "sess-1", "req-1");
    assert_eq!(result["structuredOutput"]["name"], "carol");
    assert!(result.get("structuredOutputError").is_none());

    let mut emitter = HeadlessEmitter::new(OutputFormat::Json, true);
    emitter.set_structured_output_from_meta(
        serde_json::json!({
            "structuredOutputError": "output does not match the required schema"
        })
        .as_object(),
    );
    let result = emitter.build_json_result("end_turn", "sess-1", "req-1");
    assert!(result["structuredOutput"].is_null());
    assert_eq!(
        result["structuredOutputError"],
        "output does not match the required schema"
    );
}

#[test]
fn streaming_json_structured_output_emits_from_meta() {
    let mut emitter = HeadlessEmitter::new(OutputFormat::StreamingJson, true);
    emitter.on_text_chunk(r#"{"name":"#);
    emitter.on_text_chunk(r#""bob"}"#);
    assert!(emitter.text_buffer.is_empty());

    emitter.set_structured_output_from_meta(
        serde_json::json!({"structuredOutput": {"name": "bob"}}).as_object(),
    );
    let mut target = serde_json::json!({});
    emitter.attach_structured_output(&mut target);
    assert_eq!(target["structuredOutput"]["name"], "bob");
    assert!(target.get("structuredOutputError").is_none());
}

#[test]
fn broken_pipe_write_is_a_clean_latched_stop() {
    let mut emitter = HeadlessEmitter::new(OutputFormat::StreamingMessagesJson, false);
    let result = emitter.record_write_result(Err(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "pipe",
    )));
    assert!(result.is_ok(), "broken pipe is a clean stop");
    assert!(emitter.output_closed);
    assert!(emitter.take_output_error().is_none());
}

#[test]
fn hard_write_error_is_latched_and_surfaced_once() {
    let mut emitter = HeadlessEmitter::new(OutputFormat::StreamingMessagesJson, false);
    let result = emitter.record_write_result(Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "denied",
    )));
    assert!(result.is_err(), "hard error is surfaced to the caller");
    assert!(emitter.output_closed);
    let latched = emitter.take_output_error().expect("hard error latched");
    assert_eq!(latched.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(
        emitter.take_output_error().is_none(),
        "taken once, then cleared"
    );
}

#[test]
fn first_hard_write_error_wins_the_latch() {
    let mut emitter = HeadlessEmitter::new(OutputFormat::Json, false);
    let _ = emitter.record_write_result(Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "first",
    )));
    let _ = emitter.record_write_result(Err(std::io::Error::other("second")));
    assert_eq!(
        emitter.take_output_error().map(|e| e.kind()),
        Some(std::io::ErrorKind::PermissionDenied)
    );
}

#[test]
fn successful_write_leaves_no_latched_error() {
    let mut emitter = HeadlessEmitter::new(OutputFormat::Plain, false);
    assert!(emitter.record_write_result(Ok(())).is_ok());
    assert!(!emitter.output_closed);
    assert!(emitter.take_output_error().is_none());
}

#[test]
fn parse_json_schema_rejects_non_objects_and_invalid_json() {
    assert!(super::parse_json_schema(r#"{"type":"object"}"#).is_ok());
    assert!(
        super::parse_json_schema(r#"[1,2,3]"#)
            .unwrap_err()
            .to_string()
            .contains("must be a JSON object")
    );
    assert!(
        super::parse_json_schema(r#"{not json"#)
            .unwrap_err()
            .to_string()
            .contains("invalid JSON")
    );
}

#[test]
fn json_emitter_truncates_failed_attempt_buffers_without_losing_prior_step() {
    let mut emitter = HeadlessEmitter::new(OutputFormat::Json, false);

    // Step 1 committed output.
    emitter.note_attempt_boundary(Some("req-1"), Some(1));
    emitter.on_thought_chunk("step1-thought ");
    emitter.on_text_chunk("step1-text ");

    // Step 2 attempt 1 partial output, then retry discards it.
    emitter.note_attempt_boundary(Some("req-2"), Some(1));
    emitter.on_thought_chunk("broken-thought");
    emitter.on_text_chunk("broken-text");
    emitter.discard_failed_attempt_buffers("req-2", 1);

    // Step 2 attempt 2 succeeds cleanly.
    emitter.note_attempt_boundary(Some("req-2"), Some(2));
    emitter.on_thought_chunk("clean-thought");
    emitter.on_text_chunk("clean-text");

    assert_eq!(emitter.thought_buffer, "step1-thought clean-thought");
    assert_eq!(emitter.text_buffer, "step1-text clean-text");
}

#[test]
fn headless_turn_failed_stop_reason_maps_solaris_context_overflow() {
    assert_eq!(
        super::headless_turn_failed_stop_reason("context-overflow"),
        Some("context_window_exceeded")
    );
    assert_eq!(
        super::headless_turn_failed_stop_reason("context-length-exceeded"),
        Some("context_window_exceeded")
    );
    assert_eq!(
        super::headless_turn_failed_stop_reason("context_window_exceeded"),
        Some("context_window_exceeded")
    );
    assert_eq!(super::headless_turn_failed_stop_reason("model-error"), None);
    assert_eq!(
        super::headless_turn_failed_stop_reason("invalid-request"),
        None
    );
}

#[test]
fn headless_startup_intent_and_materialize_ctx_enforce_canonical_rules() {
    use crate::app::session_startup::{
        SessionStartupIntent, StartupFlagError, TitleResolution,
    };

    // Bare `--resume` (empty string) maps to MostRecentForCwd.
    let bare = HeadlessOptions {
        resume: Some(String::new()),
        ..Default::default()
    };
    assert_eq!(
        super::headless_startup_intent(&bare).unwrap(),
        SessionStartupIntent::Resume {
            session_id: None,
            most_recent_for_cwd: true,
        }
    );

    // `-s` with `-r` without `--fork-session` fails closed.
    let bad_sid = HeadlessOptions {
        resume: Some("sess-1".into()),
        session_id: Some("11111111-1111-4111-8111-111111111111".into()),
        ..Default::default()
    };
    assert_eq!(
        super::headless_startup_intent(&bad_sid).unwrap_err(),
        StartupFlagError::SessionIdRequiresFork
    );

    // `--fork-session` without `-r`/`-c` fails closed.
    let bad_fork = HeadlessOptions {
        fork_session: true,
        ..Default::default()
    };
    assert_eq!(
        super::headless_startup_intent(&bad_fork).unwrap_err(),
        StartupFlagError::ForkRequiresResumeOrContinue
    );

    // `--fork-session` with `--worktree` fails closed.
    let bad_fork_wt = HeadlessOptions {
        resume: Some("sess-1".into()),
        fork_session: true,
        worktree: Some(String::new()),
        ..Default::default()
    };
    assert_eq!(
        super::headless_startup_intent(&bad_fork_wt).unwrap_err(),
        StartupFlagError::ForkWithWorktree
    );

    // `resume_title_pinned` controls post-sandbox title re-resolution.
    let pinned = HeadlessOptions {
        resume_title_pinned: true,
        ..Default::default()
    };
    assert_eq!(
        super::headless_materialize_ctx(&pinned).title_resolution,
        TitleResolution::PinnedPreSandbox
    );
    let unpinned = HeadlessOptions::default();
    assert_eq!(
        super::headless_materialize_ctx(&unpinned).title_resolution,
        TitleResolution::Allowed
    );
}

#[derive(Clone, Default)]
struct SharedBufferWriter {
    buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
}

impl SharedBufferWriter {
    fn text(&self) -> String {
        String::from_utf8(self.buf.lock().unwrap().clone()).expect("valid utf8 output")
    }
}

impl std::io::Write for SharedBufferWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn test_headless_runtime_config(api_base_url: &str) -> RuntimeConfig {
    diagnostics::tls::install_ring_provider_once();
    let mut models = indexmap::IndexMap::new();
    models.insert(
        "openai/gpt-5".to_owned(),
        grow_runtime::ResolvedModelEntry {
            key: "openai/gpt-5".to_owned(),
            provider_id: "openai".to_owned(),
            wire_model: "gpt-5".to_owned(),
            display_name: "GPT-5".to_owned(),
            protocol: grow_runtime::ProviderProtocol::OpenaiResponses,
            base_url: api_base_url.to_owned(),
            api_key: Some("sk-test-headless".to_owned()),
            env_key: None,
            extra_headers: indexmap::IndexMap::new(),
            context_window: 128_000,
            max_output_tokens: 4_096,
            supports_images: true,
            reasoning_efforts: vec![ReasoningEffort::Medium, ReasoningEffort::High],
        },
    );
    RuntimeConfig {
        default_model: Some("openai/gpt-5".to_owned()),
        subagent_model: Some("openai/gpt-5".to_owned()),
        classifier_model: Some("openai/gpt-5".to_owned()),
        models,
        permission_mode: PermissionMode::AlwaysApprove,
        ..RuntimeConfig::default()
    }
}

#[tokio::test]
async fn headless_recovers_cleanly_from_receiver_delta_lag_for_json_and_streaming_messages() {
    let server = test_support::mock_server::MockInferenceServer::start()
        .await
        .unwrap();
    let expected_reply: String = (0..40)
        .map(|i| format!("segment-{i:02}-payload "))
        .collect();
    server.set_response(expected_reply.clone());

    for format in [OutputFormat::Json, OutputFormat::StreamingMessagesJson] {
        let workspace = tempfile::tempdir().unwrap();
        let grow_home = tempfile::tempdir().unwrap();
        let cfg = test_headless_runtime_config(&server.url());
        let controller = RuntimeController::new(
            workspace.path().to_path_buf(),
            Some(grow_home.path().to_path_buf()),
            cfg,
            None,
        );
        let snap = controller
            .new_session(NewSessionParams {
                is_non_interactive: true,
                permission_mode: Some(PermissionMode::AlwaysApprove),
                ..Default::default()
            })
            .await
            .unwrap();
        let baseline_turn = controller
            .latest_main_turn_id_for(Some(&snap.session_id))
            .await;

        // Subscribe with tiny delta caps so unread deltas deterministically trigger `Lagged`.
        let mut rx = controller.subscribe_with_config(
            grow_runtime::events::RuntimeEventChannelConfig {
                max_delta_items: 1,
                max_delta_bytes: 16,
                max_coalesced_delta_bytes: 8,
            },
        );
        let prompt_id = format!("headless-lag-{}", uuid::Uuid::new_v4());
        controller
            .submit_prompt_with_skills_for(
                Some(&snap.session_id),
                vec![grow_runtime::ContentPart::text("Stream heavily")],
                Vec::new(),
                false,
                Some(&prompt_id),
            )
            .await
            .unwrap();
        // Wait for the turn to settle before entering the headless loop so lag is guaranteed.
        controller
            .wait_until_idle(Some(Duration::from_secs(10)))
            .await
            .unwrap();

        let sink = SharedBufferWriter::default();
        let mut emitter = HeadlessEmitter::with_writer(format, false, Box::new(sink.clone()));
        emitter.begin_session(SessionContext {
            session_id: snap.session_id.clone(),
            model: Some("openai/gpt-5".into()),
            cwd: snap.cwd.to_string_lossy().into_owned(),
            permission_mode: Some("yolo".into()),
            mcp_servers: Vec::new(),
            include_partial_messages: format == OutputFormat::StreamingMessagesJson,
            context_window: Some(128_000),
        });
        emitter.mark_prompt_started();

        let opts = HeadlessOptions {
            output_format: format,
            include_partial_messages: format == OutputFormat::StreamingMessagesJson,
            wait_for_background: false,
            permission_mode: PermissionMode::AlwaysApprove,
            ..Default::default()
        };
        tokio::time::timeout(
            Duration::from_secs(5),
            run_headless_event_loop(
                &controller,
                &mut rx,
                &mut emitter,
                &snap.session_id,
                Some(&prompt_id),
                baseline_turn.as_deref(),
                snap.history.latest_index,
                &opts,
                CancellationToken::new(),
            ),
        )
        .await
        .expect("headless must not hang on receiver delta lag")
        .expect("headless loop must complete cleanly");

        let rendered = sink.text();
        match format {
            OutputFormat::Json => {
                let parsed: Value =
                    serde_json::from_str(&rendered).expect("output must be valid JSON");
                assert_eq!(parsed["stopReason"], "end_turn");
                assert_eq!(parsed["sessionId"], snap.session_id);
                assert_eq!(
                    parsed["text"], expected_reply,
                    "Json format must backfill full authoritative text after delta lag"
                );
            }
            OutputFormat::StreamingMessagesJson => {
                let lines: Vec<Value> = rendered
                    .lines()
                    .map(|l| serde_json::from_str(l).expect("each NDJSON line must be valid JSON"))
                    .collect();
                assert!(
                    lines
                        .iter()
                        .any(|l| l["type"] == "system" && l["subtype"] == "init"),
                    "expected system/init line: {lines:?}"
                );
                let result = lines.last().expect("terminal result line");
                assert_eq!(result["type"], "result");
                assert_eq!(result["subtype"], "success");
                assert_eq!(result["is_error"], false);
                assert_eq!(result["session_id"], snap.session_id);
            }
            _ => unreachable!(),
        }
        controller.shutdown().await;
    }
}

#[tokio::test]
async fn headless_reconciles_snapshot_when_turn_completed_before_watch_reconnect() {
    let server = test_support::mock_server::MockInferenceServer::start()
        .await
        .unwrap();
    server.set_response("AUTHORITATIVE_SNAPSHOT_RECOVERY_TEXT");

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let cfg = test_headless_runtime_config(&server.url());
    let controller = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        None,
    );
    let snap = controller
        .new_session(NewSessionParams {
            is_non_interactive: true,
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    let baseline_turn = controller
        .latest_main_turn_id_for(Some(&snap.session_id))
        .await;

    let prompt_id = format!("headless-snap-{}", uuid::Uuid::new_v4());
    controller
        .submit_prompt_with_skills_for(
            Some(&snap.session_id),
            vec![grow_runtime::ContentPart::text("Recover via snapshot")],
            Vec::new(),
            false,
            Some(&prompt_id),
        )
        .await
        .unwrap();
    controller
        .wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();
    let post_snap = controller.snapshot_for(Some(&snap.session_id)).await.unwrap();

    // Simulate Solaris `slow-observer` reconnecting AFTER `turn_completed`: the receiver sees ONLY
    // `RuntimeEvent::Snapshot` and NEVER receives `RuntimeEvent::TurnCompleted`.
    for format in [
        OutputFormat::Plain,
        OutputFormat::Json,
        OutputFormat::StreamingJson,
        OutputFormat::StreamingMessagesJson,
    ] {
        let tx = grow_runtime::RuntimeEventSender::new().scoped(&snap.session_id);
        let mut rx = tx.subscribe();
        tx.send(RuntimeEvent::Snapshot(Box::new(post_snap.clone())));

        let sink = SharedBufferWriter::default();
        let mut emitter = HeadlessEmitter::with_writer(format, false, Box::new(sink.clone()));
        emitter.begin_session(SessionContext {
            session_id: snap.session_id.clone(),
            model: Some("openai/gpt-5".into()),
            cwd: snap.cwd.to_string_lossy().into_owned(),
            permission_mode: Some("yolo".into()),
            mcp_servers: Vec::new(),
            include_partial_messages: false,
            context_window: Some(128_000),
        });
        emitter.mark_prompt_started();

        let opts = HeadlessOptions {
            output_format: format,
            wait_for_background: false,
            permission_mode: PermissionMode::AlwaysApprove,
            ..Default::default()
        };
        tokio::time::timeout(
            Duration::from_secs(5),
            run_headless_event_loop(
                &controller,
                &mut rx,
                &mut emitter,
                &snap.session_id,
                Some(&prompt_id),
                baseline_turn.as_deref(),
                snap.history.latest_index,
                &opts,
                CancellationToken::new(),
            ),
        )
        .await
        .expect("headless must reconcile Snapshot without hanging for dropped TurnCompleted")
        .expect("headless reconciliation must succeed");

        let rendered = sink.text();
        match format {
            OutputFormat::Plain => {
                assert_eq!(rendered, "AUTHORITATIVE_SNAPSHOT_RECOVERY_TEXT\n");
            }
            OutputFormat::Json => {
                let parsed: Value = serde_json::from_str(&rendered).unwrap();
                assert_eq!(parsed["stopReason"], "end_turn");
                assert_eq!(parsed["text"], "AUTHORITATIVE_SNAPSHOT_RECOVERY_TEXT");
            }
            OutputFormat::StreamingJson => {
                let lines: Vec<Value> = rendered
                    .lines()
                    .map(|l| serde_json::from_str(l).unwrap())
                    .collect();
                assert!(
                    lines
                        .iter()
                        .any(|l| l["type"] == "text" && l["data"] == "AUTHORITATIVE_SNAPSHOT_RECOVERY_TEXT")
                );
                assert_eq!(lines.last().unwrap()["type"], "end");
                assert_eq!(lines.last().unwrap()["stopReason"], "end_turn");
            }
            OutputFormat::StreamingMessagesJson => {
                let lines: Vec<Value> = rendered
                    .lines()
                    .map(|l| serde_json::from_str(l).unwrap())
                    .collect();
                let result = lines.last().unwrap();
                assert_eq!(result["type"], "result");
                assert_eq!(result["subtype"], "success");
                assert_eq!(result["result"], "AUTHORITATIVE_SNAPSHOT_RECOVERY_TEXT");
            }
        }
    }
    controller.shutdown().await;
}

#[tokio::test]
async fn headless_resumed_session_snapshot_does_not_exit_on_prior_turn() {
    use test_support::mock_server::{
        InferenceEndpoint, InferenceRequestMatcher, ScriptedResponse,
    };

    let server = test_support::mock_server::MockInferenceServer::start()
        .await
        .unwrap();
    server.set_response("PRIOR_TURN_ONE_ANSWER");

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let cfg = test_headless_runtime_config(&server.url());
    let controller = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        None,
    );
    let snap = controller
        .new_session(NewSessionParams {
            is_non_interactive: true,
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();

    // Complete historical Turn 1 (simulating a resumed session with prior completed turns).
    controller
        .submit_prompt(vec![grow_runtime::ContentPart::text("Turn 1")], false)
        .await
        .unwrap();
    controller
        .wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    let post_turn1_snap = controller.snapshot_for(Some(&snap.session_id)).await.unwrap();
    let baseline_turn = controller
        .latest_main_turn_id_for(Some(&snap.session_id))
        .await;
    assert!(baseline_turn.is_some());
    let baseline_msg_idx = post_turn1_snap.history.latest_index;

    // Gate Turn 2 so it stays active when a recovery snapshot arrives.
    let mut turn2_exp = server.expect_response_blocked(
        "resumed-turn-2",
        InferenceRequestMatcher::foreground(InferenceEndpoint::Responses),
        ScriptedResponse::sse(test_support::sse::responses_api_script_exact(
            "SECOND_TURN_TWO_ANSWER",
            "gpt-5",
        )),
    );

    let mut rx = controller.subscribe();
    let prompt_id = format!("headless-resume-{}", uuid::Uuid::new_v4());
    controller
        .submit_prompt_with_skills_for(
            Some(&snap.session_id),
            vec![grow_runtime::ContentPart::text("Turn 2")],
            Vec::new(),
            false,
            Some(&prompt_id),
        )
        .await
        .unwrap();
    turn2_exp.wait_blocked().await;

    // Reconcile while Turn 2 is active must report Active (never Turn 1's Completed state!).
    let mid_state = controller
        .reconcile_main_turn_for(
            Some(&snap.session_id),
            Some(&prompt_id),
            baseline_turn.as_deref(),
            baseline_msg_idx,
        )
        .await
        .unwrap();
    assert!(
        matches!(mid_state, MainTurnReconcileState::Active),
        "reconcile must not misattribute prior Turn 1 while Turn 2 is active: {mid_state:?}"
    );

    // Release Turn 2 and drive headless loop to completion.
    let sink = SharedBufferWriter::default();
    let mut emitter = HeadlessEmitter::with_writer(OutputFormat::Json, false, Box::new(sink.clone()));
    emitter.mark_prompt_started();
    let opts = HeadlessOptions {
        output_format: OutputFormat::Json,
        wait_for_background: false,
        permission_mode: PermissionMode::AlwaysApprove,
        ..Default::default()
    };

    let release_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        turn2_exp.release();
        turn2_exp.wait_satisfied().await;
    });

    tokio::time::timeout(
        Duration::from_secs(10),
        run_headless_event_loop(
            &controller,
            &mut rx,
            &mut emitter,
            &snap.session_id,
            Some(&prompt_id),
            baseline_turn.as_deref(),
            baseline_msg_idx,
            &opts,
            CancellationToken::new(),
        ),
    )
    .await
    .expect("resumed headless loop must finish Turn 2")
    .expect("resumed headless loop must succeed");
    release_handle.await.unwrap();

    let parsed: Value = serde_json::from_str(&sink.text()).unwrap();
    assert_eq!(parsed["stopReason"], "end_turn");
    assert_eq!(parsed["text"], "SECOND_TURN_TWO_ANSWER");
    controller.shutdown().await;
}

#[tokio::test]
async fn headless_cancel_drain_handles_lag_without_hanging() {
    use test_support::mock_server::{
        InferenceEndpoint, InferenceRequestMatcher, ScriptedResponse,
    };

    let server = test_support::mock_server::MockInferenceServer::start()
        .await
        .unwrap();
    let mut blocked = server.expect_response_blocked(
        "cancel-blocked-turn",
        InferenceRequestMatcher::foreground(InferenceEndpoint::Responses),
        ScriptedResponse::sse(test_support::sse::responses_api_script_exact(
            "part-1 part-2 part-3 part-4 part-5",
            "gpt-5",
        )),
    );

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let cfg = test_headless_runtime_config(&server.url());
    let controller = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        None,
    );
    let snap = controller
        .new_session(NewSessionParams {
            is_non_interactive: true,
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    let baseline_turn = controller
        .latest_main_turn_id_for(Some(&snap.session_id))
        .await;

    let mut rx = controller.subscribe_with_config(
        grow_runtime::events::RuntimeEventChannelConfig {
            max_delta_items: 1,
            max_delta_bytes: 4,
            max_coalesced_delta_bytes: 4,
        },
    );
    let prompt_id = format!("headless-cancel-{}", uuid::Uuid::new_v4());
    controller
        .submit_prompt_with_skills_for(
            Some(&snap.session_id),
            vec![grow_runtime::ContentPart::text("Cancel me while lagged")],
            Vec::new(),
            false,
            Some(&prompt_id),
        )
        .await
        .unwrap();
    blocked.wait_blocked().await;

    let sink = SharedBufferWriter::default();
    let mut emitter = HeadlessEmitter::with_writer(OutputFormat::Json, false, Box::new(sink.clone()));
    emitter.mark_prompt_started();
    let opts = HeadlessOptions {
        output_format: OutputFormat::Json,
        wait_for_background: false,
        permission_mode: PermissionMode::AlwaysApprove,
        ..Default::default()
    };
    let cancel = CancellationToken::new();
    cancel.cancel();

    tokio::time::timeout(
        Duration::from_secs(5),
        run_headless_event_loop(
            &controller,
            &mut rx,
            &mut emitter,
            &snap.session_id,
            Some(&prompt_id),
            baseline_turn.as_deref(),
            snap.history.latest_index,
            &opts,
            cancel,
        ),
    )
    .await
    .expect("cancel drain must settle quickly even with delta lag")
    .expect("cancel drain returns Ok");

    let parsed: Value = serde_json::from_str(&sink.text()).unwrap();
    assert_eq!(parsed["stopReason"], "cancelled");
    blocked.release();
    controller.shutdown().await;
}

#[tokio::test]
async fn headless_wait_for_background_does_not_drop_summary_turn_on_tick_or_watch_race() {
    use test_support::mock_server::{
        InferenceEndpoint, InferenceRequestMatcher, ScriptedResponse,
    };

    let server = test_support::mock_server::MockInferenceServer::start()
        .await
        .unwrap();
    server.set_response("TURN_1_STARTED_BG");

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let cfg = test_headless_runtime_config(&server.url());
    let controller = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        None,
    );
    let snap = controller
        .new_session(NewSessionParams {
            is_non_interactive: true,
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    let baseline_turn = controller
        .latest_main_turn_id_for(Some(&snap.session_id))
        .await;
    let baseline_msg_idx = snap.history.latest_index;

    let prompt_id = format!("headless-bg-race-{}", uuid::Uuid::new_v4());
    controller
        .submit_prompt_with_skills_for(
            Some(&snap.session_id),
            vec![grow_runtime::ContentPart::text("Start background task")],
            Vec::new(),
            false,
            Some(&prompt_id),
        )
        .await
        .unwrap();
    controller
        .wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();
    let turn1_id = controller
        .latest_main_turn_id_for(Some(&snap.session_id))
        .await
        .expect("Turn 1 must record a turnId");

    // Start Turn 2 (simulating a background wake summary turn) and gate it while `bg_poll_tick`
    // ticks in the headless loop.
    let mut turn2_exp = server.expect_response_blocked(
        "bg-summary-turn-2",
        InferenceRequestMatcher::foreground(InferenceEndpoint::Responses),
        ScriptedResponse::sse(test_support::sse::responses_api_script_exact(
            "TURN_2_BG_SUMMARY",
            "gpt-5",
        )),
    );
    controller
        .submit_prompt_with_skills_for(
            Some(&snap.session_id),
            vec![grow_runtime::ContentPart::text("Summarize background result")],
            Vec::new(),
            false,
            None,
        )
        .await
        .unwrap();
    turn2_exp.wait_blocked().await;

    // Scenario A: `rx` only saw Turn 1's events; Turn 2 finishes inside Solaris while `rx` is
    // momentarily empty (WatchStream race) and `bg_poll_tick` fires. The loop MUST detect
    // `latest_main_turn_id_for != turn1_id` and reconcile Turn 2 authoritatively.
    let tx_watch_race = grow_runtime::RuntimeEventSender::new().scoped(&snap.session_id);
    let mut rx_watch_race = tx_watch_race.subscribe();
    tx_watch_race.send(RuntimeEvent::TextDelta {
        conversation_id: "main".into(),
        turn_id: turn1_id.clone(),
        request_ref: None,
        attempt: Some(1),
        delta: "TURN_1_STARTED_BG".into(),
    });
    tx_watch_race.send(RuntimeEvent::TurnCompleted {
        conversation_id: "main".into(),
        turn_id: turn1_id.clone(),
        prompt_id: Some(prompt_id.clone()),
        usage: PromptUsage::default(),
        structured_output: None,
    });

    let sink_race = SharedBufferWriter::default();
    let mut emitter_race =
        HeadlessEmitter::with_writer(OutputFormat::Json, false, Box::new(sink_race.clone()));
    emitter_race.mark_prompt_started();
    let opts = HeadlessOptions {
        output_format: OutputFormat::Json,
        wait_for_background: true,
        background_wait_timeout: Duration::from_secs(5),
        permission_mode: PermissionMode::AlwaysApprove,
        ..Default::default()
    };

    let release_ctrl = Arc::clone(&controller);
    let release_handle = tokio::spawn(async move {
        // Ensure at least one `bg_poll_tick` (100ms) fires while Turn 2 is active.
        tokio::time::sleep(Duration::from_millis(150)).await;
        turn2_exp.release();
        turn2_exp.wait_satisfied().await;
        release_ctrl
            .wait_until_idle(Some(Duration::from_secs(10)))
            .await
            .unwrap();
    });

    tokio::time::timeout(
        Duration::from_secs(10),
        run_headless_event_loop(
            &controller,
            &mut rx_watch_race,
            &mut emitter_race,
            &snap.session_id,
            Some(&prompt_id),
            baseline_turn.as_deref(),
            baseline_msg_idx,
            &opts,
            CancellationToken::new(),
        ),
    )
    .await
    .expect("watch-race bg wait loop must settle")
    .expect("watch-race bg wait loop must succeed");
    release_handle.await.unwrap();

    let turn2_id = controller
        .latest_main_turn_id_for(Some(&snap.session_id))
        .await
        .expect("Turn 2 must record a turnId");
    assert_ne!(turn1_id, turn2_id);

    let parsed_race: Value = serde_json::from_str(&sink_race.text()).unwrap();
    assert_eq!(parsed_race["stopReason"], "end_turn");
    assert_eq!(parsed_race["requestId"], turn2_id);
    assert!(
        parsed_race["text"]
            .as_str()
            .is_some_and(|t| t.contains("TURN_2_BG_SUMMARY")),
        "bg_poll_tick must reconcile Turn 2 instead of exiting with stale Turn 1: {parsed_race}"
    );

    // Scenario B: Turn 2's live events are already queued in `rx` behind Turn 1's `TurnCompleted`
    // while both turns are already settled (`!has_pending_background_or_root_work()`).
    let tx_queued = grow_runtime::RuntimeEventSender::new().scoped(&snap.session_id);
    let mut rx_queued = tx_queued.subscribe();
    tx_queued.send(RuntimeEvent::TextDelta {
        conversation_id: "main".into(),
        turn_id: turn1_id.clone(),
        request_ref: None,
        attempt: Some(1),
        delta: "TURN_1_STARTED_BG".into(),
    });
    tx_queued.send(RuntimeEvent::TurnCompleted {
        conversation_id: "main".into(),
        turn_id: turn1_id.clone(),
        prompt_id: Some(prompt_id.clone()),
        usage: PromptUsage::default(),
        structured_output: None,
    });
    tx_queued.send(RuntimeEvent::TurnStarted {
        conversation_id: "main".into(),
        turn_id: turn2_id.clone(),
        prompt_id: None,
    });
    tx_queued.send(RuntimeEvent::TextDelta {
        conversation_id: "main".into(),
        turn_id: turn2_id.clone(),
        request_ref: None,
        attempt: Some(1),
        delta: "TURN_2_BG_SUMMARY".into(),
    });
    tx_queued.send(RuntimeEvent::TurnCompleted {
        conversation_id: "main".into(),
        turn_id: turn2_id.clone(),
        prompt_id: None,
        usage: PromptUsage::default(),
        structured_output: None,
    });

    let sink_queued = SharedBufferWriter::default();
    let mut emitter_queued =
        HeadlessEmitter::with_writer(OutputFormat::Json, false, Box::new(sink_queued.clone()));
    emitter_queued.mark_prompt_started();

    tokio::time::timeout(
        Duration::from_secs(5),
        run_headless_event_loop(
            &controller,
            &mut rx_queued,
            &mut emitter_queued,
            &snap.session_id,
            Some(&prompt_id),
            baseline_turn.as_deref(),
            baseline_msg_idx,
            &opts,
            CancellationToken::new(),
        ),
    )
    .await
    .expect("queued Turn 2 bg wait loop must settle")
    .expect("queued Turn 2 bg wait loop must succeed");

    let parsed_queued: Value = serde_json::from_str(&sink_queued.text()).unwrap();
    assert_eq!(parsed_queued["stopReason"], "end_turn");
    assert_eq!(parsed_queued["requestId"], turn2_id);
    assert_eq!(parsed_queued["text"], "TURN_1_STARTED_BGTURN_2_BG_SUMMARY");
    controller.shutdown().await;
}
