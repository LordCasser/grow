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
