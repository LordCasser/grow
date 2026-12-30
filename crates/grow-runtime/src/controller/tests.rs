use super::*;

#[test]
fn draft_queue_preserves_image_attachments_roundtrip() {
    let parts = vec![
        ContentPart::text("inspect this screenshot"),
        ContentPart::image("image/png", "iVBORw0KGgoAAAANSUhEUg=="),
    ];
    let attachments = content_parts_to_draft_attachments(&parts);
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].media_type, "image/png");

    let mut queue = DraftQueue::new();
    let item = queue.enqueue("inspect this screenshot".to_owned(), attachments);
    let restored = draft_item_to_content_parts(&item);
    assert_eq!(restored.len(), 2);
    assert!(matches!(
        &restored[0],
        ContentPart::Text { text } if text == "inspect this screenshot"
    ));
    assert!(matches!(
        &restored[1],
        ContentPart::Image { media_type, data }
            if media_type == "image/png" && data == "iVBORw0KGgoAAAANSUhEUg=="
    ));

    // Image-only submission must not emit an extraneous empty text part.
    let img_only = vec![ContentPart::image("image/webp", "UklGRg==")];
    let img_item = queue.enqueue(String::new(), content_parts_to_draft_attachments(&img_only));
    let restored_img = draft_item_to_content_parts(&img_item);
    assert_eq!(restored_img.len(), 1);
    assert!(matches!(
        &restored_img[0],
        ContentPart::Image { media_type, data }
            if media_type == "image/webp" && data == "UklGRg=="
    ));
}

#[tokio::test]
async fn persistent_session_overrides_core_tools_and_limits_survive_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    // Configure one dummy model and one disk-disabled MCP server in config.toml.
    let cfg_toml = r#"
[provider.test]
protocol = "openai"
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000

[mcp_servers.offline_srv]
enabled = false
command = "nonexistent-mcp-binary-for-test"
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();

    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, None);
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // 1. Enable disk-disabled MCP server at Session scope -> persists in Solaris journal,
    //    never mutates config.toml.
    let mcp_resp = ctrl
        .set_mcp_server_enabled_for(
            Some(&sid),
            "offline_srv",
            true,
            OverrideScopeKind::Session,
        )
        .await
        .unwrap();
    let srv = mcp_resp
        .servers
        .iter()
        .find(|s| s.name == "offline_srv")
        .expect("offline_srv must be listed");
    assert!(srv.enabled);
    assert_eq!(srv.provenance, crate::EffectiveProvenance::SessionOverride);
    assert!(
        std::fs::read_to_string(grow_home.join("config.toml"))
            .unwrap()
            .contains("enabled = false"),
        "Session scope must not mutate config.toml"
    );

    // 2. Disable built-in core tool `bash` at Session scope; reserved tool must be rejected.
    ctrl.set_tool_override_for(Some(&sid), "bash", TriStateOverride::Disabled)
        .await
        .unwrap();
    assert!(
        ctrl.set_tool_override_for(Some(&sid), "task_board", TriStateOverride::Disabled)
            .await
            .is_err(),
        "Solaris reserved tools must not be overridable"
    );

    // 3. Apply durable positive-integer session limits (`>= 1`).
    let updated_limits = ctrl
        .update_session_limits_for(
            Some(&sid),
            crate::SessionLimitsPatch::parse_kv_args("max_turn_steps=55 max_session_tokens=300000")
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(updated_limits.get("maxTurnSteps"), Some(&55));
    assert_eq!(updated_limits.get("maxSessionTokens"), Some(&300_000));

    // 4. Close and reopen the session -> overrides & limits must survive!
    ctrl.close_session(&sid, "test-reopen").await;
    let _reopened = ctrl.load_session(&sid).await.unwrap();

    let ov = ctrl.session_overrides_for(Some(&sid)).await.unwrap();
    assert_eq!(
        ov.session.tool_groups.get(&mcp_tool_group_id("offline_srv")),
        Some(&ToolOverrideState::Enabled)
    );
    assert_eq!(
        ov.session.tools.get("bash"),
        Some(&ToolOverrideState::Disabled)
    );

    let reopened_mcp = ctrl.list_mcp_servers_info_for(Some(&sid)).await;
    let reopened_srv = reopened_mcp
        .servers
        .iter()
        .find(|s| s.name == "offline_srv")
        .unwrap();
    assert!(
        reopened_srv.enabled,
        "rehydrated session-enabled MCP server must remain enabled after reopen"
    );
    assert_eq!(
        reopened_srv.provenance,
        crate::EffectiveProvenance::SessionOverride
    );

    let reopened_limits = ctrl.session_limits_for(Some(&sid)).await.unwrap();
    assert_eq!(reopened_limits.get("maxTurnSteps"), Some(&55));
    assert_eq!(reopened_limits.get("maxSessionTokens"), Some(&300_000));

    ctrl.shutdown().await;
}

struct ScriptedProtocol {
    replies: parking_lot::Mutex<std::collections::VecDeque<solaris_agent::Result<Value>>>,
    probe_calls: std::sync::atomic::AtomicUsize,
}

impl ScriptedProtocol {
    fn new(replies: Vec<solaris_agent::Result<Value>>) -> Arc<Self> {
        Arc::new(Self {
            replies: parking_lot::Mutex::new(replies.into()),
            probe_calls: std::sync::atomic::AtomicUsize::new(0),
        })
    }
}

#[async_trait::async_trait]
impl Protocol for ScriptedProtocol {
    async fn stream(&self, request: Value) -> solaris_agent::Result<solaris_agent::ModelStream> {
        let last_msg = request
            .pointer("/payload/messages")
            .and_then(Value::as_array)
            .and_then(|msgs| msgs.last())
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str);
        if last_msg.is_some_and(|s| s.contains("generating the session title")) {
            let text = r#"{"session_title":"Scripted session title"}"#;
            let events = vec![
                Ok(json!({"type": "delta", "kind": "text", "text": text})),
                Ok(json!({
                    "type": "result",
                    "text": text,
                    "stop": "stop",
                    "usage": { "input": 0, "output": 0 }
                })),
            ];
            return Ok(Box::pin(futures::stream::iter(events)));
        }
        if last_msg.is_some_and(|s| s.contains("Write ONE sentence recap body")) {
            let text = "We completed the scripted test turns.";
            let events = vec![
                Ok(json!({"type": "delta", "kind": "text", "text": text})),
                Ok(json!({
                    "type": "result",
                    "text": text,
                    "stop": "stop",
                    "usage": { "input": 0, "output": 0 }
                })),
            ];
            return Ok(Box::pin(futures::stream::iter(events)));
        }
        let is_probe = last_msg.is_some_and(|s| s.contains("Goal completion auditor"));
        if is_probe {
            self.probe_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let mut next = self
            .replies
            .lock()
            .pop_front()
            .unwrap_or_else(|| {
                Ok(json!({
                    "text": "done",
                    "stop": "stop",
                    "usage": { "input": 10, "output": 5 }
                }))
            })?;
        if next.get("type").is_none() {
            next["type"] = json!("result");
        }
        let text = next["text"].as_str().unwrap_or("").to_owned();
        let mut events = Vec::new();
        if !text.is_empty() {
            events.push(Ok(json!({"type": "delta", "kind": "text", "text": text})));
        }
        events.push(Ok(next));
        Ok(Box::pin(futures::stream::iter(events)))
    }
}

#[tokio::test]
async fn goal_settle_enforces_real_budget_stalls_bounce_cap_and_fail_open_critic() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000

[goal]
verify_completion = true
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
    assert!(cfg.goal_verify_completion);

    // Scenario A: Real token budget enforcement inside `build_root_goal_settle_policy`.
    // Model consumes 600 input + 400 output = 1000 tokens (>= 500 budget) on turn 1 ->
    // settle policy reads real `session.usage()` and pauses the Goal immediately!
    let proto_budget = ScriptedProtocol::new(vec![Ok(json!({
        "text": "working on step 1",
        "stop": "stop",
        "usage": { "input": 600, "output": 400 }
    }))]);
    let ctrl_budget = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        cfg.clone(),
        Some(proto_budget),
    );
    let snap_b = ctrl_budget
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid_b = snap_b.session_id.clone();
    ctrl_budget
        .set_goal_for(Some(&sid_b), Some(GoalState::new("Ship A", Some(500))))
        .await
        .unwrap();
    ctrl_budget
        .submit_prompt_for(Some(&sid_b), vec![ContentPart::text("start")], false)
        .await
        .unwrap();
    let paused_ok = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let st = ctrl_budget.session_state(Some(&sid_b)).await.unwrap();
            if st
                .goal
                .read()
                .as_ref()
                .is_some_and(|g| g.status == GoalStatus::Paused)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    if paused_ok.is_err() {
        let st = ctrl_budget.session_state(Some(&sid_b)).await.unwrap();
        panic!(
            "real token usage must pause Goal inside settle policy: goal={:?} usage={:?} turns={:?}",
            st.goal.read().clone(),
            st.session.usage(None, None),
            st.session.turns(Some("main")),
        );
    }
    {
        let st = ctrl_budget.session_state(Some(&sid_b)).await.unwrap();
        let g = st.goal.read().clone().unwrap();
        assert_eq!(g.status, GoalStatus::Paused);
        assert_eq!(g.continuation_turns_used, 0);
    }
    ctrl_budget.shutdown().await;

    // Scenario B: Consecutive prose-only stalls (no tool calls) trigger `GoalStatus::Blocked`
    // AND bounce cap never double-counts `continuation_turns_used`.
    let proto_stall = ScriptedProtocol::new(vec![
        Ok(json!({ "text": "prose 1", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "prose 2", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "prose 3", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "prose 4", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
    ]);
    let ctrl_stall = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        cfg.clone(),
        Some(proto_stall),
    );
    let snap_s = ctrl_stall
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid_s = snap_s.session_id.clone();
    ctrl_stall
        .set_goal_for(Some(&sid_s), Some(GoalState::new("Ship B", None)))
        .await
        .unwrap();
    ctrl_stall
        .submit_prompt_for(Some(&sid_s), vec![ContentPart::text("start")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let st = ctrl_stall.session_state(Some(&sid_s)).await.unwrap();
            if st
                .goal
                .read()
                .as_ref()
                .is_some_and(|g| g.status == GoalStatus::Blocked)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("3 prose-only turns without tool activity must block Goal");
    {
        let st = ctrl_stall.session_state(Some(&sid_s)).await.unwrap();
        let g = st.goal.read().clone().unwrap();
        assert_eq!(g.status, GoalStatus::Blocked);
        assert_eq!(g.consecutive_stalls, crate::goal::DEFAULT_MAX_CONSECUTIVE_STALLS);
        // Only 2 bounces actually continued before stall #3 blocked (no double-count!).
        assert_eq!(g.continuation_turns_used, 2);
    }
    ctrl_stall.shutdown().await;

    // Scenario C: Optional Goal completion critic (`verify_completion = true`) bounces ONCE
    // when `verified: false`, and fails open cleanly on probe error.
    let proto_critic = ScriptedProtocol::new(vec![
        // Turn 1 reply (goal already marked Completed before settle):
        Ok(json!({ "text": "All done!", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        // Critic probe #1 returns verified=false -> reopens Goal to Active and bounces!
        Ok(json!({
            "text": "{\"verified\": false, \"missing_evidence\": \"cargo test output missing\"}",
            "stop": "stop",
            "usage": { "input": 10, "output": 10 }
        })),
        // Bounce reply after critic feedback (model responds and budget/stall stops it):
        Ok(json!({ "text": "Ran cargo test: all green.", "stop": "stop", "usage": { "input": 500, "output": 500 } })),
    ]);
    let proto_critic_ref = Arc::clone(&proto_critic);
    let ctrl_critic = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        cfg.clone(),
        Some(proto_critic),
    );
    let snap_c = ctrl_critic
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid_c = snap_c.session_id.clone();
    // Activate `goal` settle preset first, then mark Goal Completed to test critic audit.
    ctrl_critic
        .set_goal_for(Some(&sid_c), Some(GoalState::new("Ship C", Some(600))))
        .await
        .unwrap();
    {
        let st = ctrl_critic.session_state(Some(&sid_c)).await.unwrap();
        st.goal.write().as_mut().unwrap().status = GoalStatus::Completed;
    }
    ctrl_critic
        .submit_prompt_for(Some(&sid_c), vec![ContentPart::text("verify")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if proto_critic_ref
                .probe_calls
                .load(std::sync::atomic::Ordering::SeqCst)
                >= 1
            {
                let st = ctrl_critic.session_state(Some(&sid_c)).await.unwrap();
                if st
                    .goal
                    .read()
                    .as_ref()
                    .is_some_and(|g| g.status != GoalStatus::Completed)
                {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("critic probe must fire once and reopen Completed Goal");
    assert_eq!(
        proto_critic_ref
            .probe_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "critic must probe at most once per turn (single-bounce)"
    );
    ctrl_critic.shutdown().await;

    // Scenario D: Critic probe transport error MUST fail open to Settle (keeping Completed).
    let proto_failopen = ScriptedProtocol::new(vec![
        Ok(json!({ "text": "Finished!", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Err(solaris_agent::Error::new("provider-unavailable", 503)),
    ]);
    let proto_failopen_ref = Arc::clone(&proto_failopen);
    let ctrl_fo = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        cfg,
        Some(proto_failopen),
    );
    let snap_fo = ctrl_fo
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid_fo = snap_fo.session_id.clone();
    ctrl_fo
        .set_goal_for(Some(&sid_fo), Some(GoalState::new("Ship D", None)))
        .await
        .unwrap();
    {
        let st = ctrl_fo.session_state(Some(&sid_fo)).await.unwrap();
        st.goal.write().as_mut().unwrap().status = GoalStatus::Completed;
    }
    ctrl_fo
        .submit_prompt_for(Some(&sid_fo), vec![ContentPart::text("finish")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let st = ctrl_fo.session_state(Some(&sid_fo)).await.unwrap();
            if proto_failopen_ref
                .probe_calls
                .load(std::sync::atomic::Ordering::SeqCst)
                >= 1
                && !is_root_conversation_active(&st.session)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("critic error must fail open and settle turn cleanly");
    {
        let st = ctrl_fo.session_state(Some(&sid_fo)).await.unwrap();
        assert_eq!(
            st.goal.read().as_ref().map(|g| g.status),
            Some(GoalStatus::Completed),
            "fail-open critic must preserve Completed status without failing turn"
        );
    }
    ctrl_fo.shutdown().await;
}

#[tokio::test]
async fn session_title_emits_fallback_and_async_llm_update_and_recap_gates_prevent_duplicates() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

    let proto = ScriptedProtocol::new(vec![
        Ok(json!({ "text": "Reply 1", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "Reply 2", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "Reply 3", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
    ]);
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let mut rx = ctrl.subscribe();

    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // Empty session cannot recap (manual or auto).
    assert_eq!(ctrl.session_recap_with_options(Some(&sid), false).await.unwrap(), None);
    assert_eq!(ctrl.session_recap_with_options(Some(&sid), true).await.unwrap(), None);

    // Turn 1: emits fallback title immediately and refines to LLM title asynchronously.
    ctrl.submit_prompt_for(
        Some(&sid),
        vec![ContentPart::text("Fix dashboard shortcut and terminal title")],
        false,
    )
    .await
    .unwrap();

    let mut titles: Vec<(String, bool)> = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while titles.len() < 2 {
            if let Ok(env) = rx.recv().await
                && let RuntimeEvent::SessionTitleUpdated {
                    title, is_manual, ..
                } = env.event
            {
                titles.push((title, is_manual));
            }
        }
    })
    .await
    .expect("must emit both fallback and async LLM SessionTitleUpdated events");
    assert_eq!(
        titles[0],
        ("Fix dashboard shortcut and terminal title".to_owned(), false)
    );
    assert_eq!(titles[1], ("Scripted session title".to_owned(), false));

    // Wait for turn 1 to settle.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            if !is_root_conversation_active(&st.session)
                && st.recap_gate.last_turn_completed_at_ms() > 0
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Manual rename emits is_manual = true.
    ctrl.rename_session(&sid, "Custom manual title").await.unwrap();
    let mut manual_seen = false;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !manual_seen {
            if let Ok(env) = rx.recv().await
                && let RuntimeEvent::SessionTitleUpdated {
                    title, is_manual, ..
                } = env.event
                && is_manual
            {
                assert_eq!(title, "Custom manual title");
                manual_seen = true;
            }
        }
    })
    .await
    .expect("rename_session must emit SessionTitleUpdated { is_manual: true }");

    // Turn 1 only (< 3 turns): auto recap must be suppressed even if aged past 3 min.
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        st.recap_gate
            .record_main_turn_completed(chrono::Utc::now().timestamp_millis() - RECAP_MIN_IDLE_MS - 5_000);
    }
    assert_eq!(
        ctrl.session_recap_with_options(Some(&sid), true).await.unwrap(),
        None,
        "auto recap must require >= 3 main turns"
    );

    // Complete turns 2 and 3.
    for msg in ["second turn", "third turn"] {
        ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text(msg)], false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let st = ctrl.session_state(Some(&sid)).await.unwrap();
                if !is_root_conversation_active(&st.session) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    // Just completed (< 3 min idle): auto recap still gated off.
    assert_eq!(
        ctrl.session_recap_with_options(Some(&sid), true).await.unwrap(),
        None,
        "auto recap must require >= 3 min idle"
    );

    // Age last turn past 3 min: first auto recap succeeds; second auto recap on same turn is suppressed!
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        st.recap_gate
            .record_main_turn_completed(chrono::Utc::now().timestamp_millis() - RECAP_MIN_IDLE_MS - 5_000);
    }
    let first_auto = ctrl.session_recap_with_options(Some(&sid), true).await.unwrap();
    assert_eq!(
        first_auto.as_deref(),
        Some("We completed the scripted test turns.")
    );
    let second_auto = ctrl.session_recap_with_options(Some(&sid), true).await.unwrap();
    assert_eq!(
        second_auto, None,
        "auto recap must NEVER fire twice without a new main turn"
    );

    // Manual /recap still works on the same turn.
    let manual = ctrl.session_recap_with_options(Some(&sid), false).await.unwrap();
    assert_eq!(
        manual.as_deref(),
        Some("We completed the scripted test turns.")
    );

    ctrl.shutdown().await;
}

struct GatedProtocol {
    gate_first: std::sync::atomic::AtomicBool,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    seen_models: Arc<parking_lot::Mutex<Vec<String>>>,
    seen_instructions: Arc<parking_lot::Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl Protocol for GatedProtocol {
    async fn stream(&self, request: Value) -> solaris_agent::Result<solaris_agent::ModelStream> {
        let last_msg = request
            .pointer("/payload/messages")
            .and_then(Value::as_array)
            .and_then(|msgs| msgs.last())
            .and_then(|m| m.get("content"))
            .and_then(Value::as_str);
        if last_msg.is_some_and(|s| s.contains("generating the session title")) {
            let text = r#"{"session_title":"Gated test"}"#;
            return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                "type": "result",
                "text": text,
                "stop": "stop",
                "usage": { "input": 0, "output": 0 }
            }))])));
        }
        let model = request
            .pointer("/model/id")
            .or_else(|| request.pointer("/payload/model"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let sys = request
            .pointer("/payload/instructions")
            .or_else(|| request.pointer("/payload/system"))
            .or_else(|| {
                request
                    .pointer("/payload/messages")
                    .and_then(Value::as_array)
                    .and_then(|msgs| {
                        msgs.iter()
                            .find(|m| m["role"].as_str() == Some("system"))
                            .and_then(|m| m.get("content"))
                    })
            })
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        self.seen_models.lock().push(model);
        self.seen_instructions.lock().push(sys);

        if self
            .gate_first
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            self.entered.notify_waiters();
            self.release.notified().await;
        }
        let events = vec![
            Ok(json!({"type": "delta", "kind": "text", "text": "ok"})),
            Ok(json!({
                "type": "result",
                "text": "ok",
                "stop": "stop",
                "usage": { "input": 10, "output": 5 }
            })),
        ];
        Ok(Box::pin(futures::stream::iter(events)))
    }
}

#[tokio::test]
async fn midturn_controls_coalesce_without_phantom_turns_survive_cancel_and_enforce_watermarks() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(ws.join(".grow/agents")).unwrap();
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::write(
        ws.join(".grow/agents/reviewer.md"),
        "---\nname: reviewer\ndescription: Reviewer\ncapabilityMode: read-only\n---\nREVIEWER_MARKER\n",
    )
    .unwrap();

    let cfg_toml = r#"
[models]
default = "test/flash"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
reasoning_efforts = ["low", "high"]

[provider.test.models.pro]
display_name = "Pro"
context_window = 64000
reasoning_efforts = ["low", "high"]
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

    // --- Case 1: Mid-turn dual agent + model switch produces ZERO phantom turns ---
    let entered1 = Arc::new(tokio::sync::Notify::new());
    let release1 = Arc::new(tokio::sync::Notify::new());
    let seen_models1 = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let seen_ins1 = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let proto1 = Arc::new(GatedProtocol {
        gate_first: std::sync::atomic::AtomicBool::new(true),
        entered: Arc::clone(&entered1),
        release: Arc::clone(&release1),
        seen_models: Arc::clone(&seen_models1),
        seen_instructions: Arc::clone(&seen_ins1),
    });
    let ctrl1 = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg.clone(), Some(proto1));
    let snap1 = ctrl1
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid1 = snap1.session_id.clone();

    ctrl1
        .submit_prompt_for(Some(&sid1), vec![ContentPart::text("turn 1")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), entered1.notified())
        .await
        .expect("turn 1 must enter protocol stream");

    // Stage BOTH /agent reviewer AND /model test/pro high while turn 1 is active!
    assert_eq!(
        ctrl1
            .switch_agent_with_watermark(
                Some(&sid1),
                "reviewer",
                Some(ControlWatermark::new(0, 1, 0)),
            )
            .await
            .unwrap()
            .1,
        ControlApplyOutcome::AppliedOrStaged
    );
    assert_eq!(
        ctrl1
            .switch_model_with_watermark(
                Some(&sid1),
                "test/pro",
                Some(ReasoningEffort::High),
                Some(ControlWatermark::new(0, 2, 0)),
            )
            .await
            .unwrap(),
        ControlApplyOutcome::AppliedOrStaged
    );
    // Out-of-order stale watermark (seq 1 < seq 2) must be rejected as Superseded!
    assert_eq!(
        ctrl1
            .switch_model_with_watermark(
                Some(&sid1),
                "test/flash",
                Some(ReasoningEffort::Low),
                Some(ControlWatermark::new(0, 1, 0)),
            )
            .await
            .unwrap(),
        ControlApplyOutcome::Superseded
    );
    // While active, committed meta must NOT have prematurely mutated!
    {
        let st = ctrl1.session_state(Some(&sid1)).await.unwrap();
        assert_eq!(st.current_model.read().as_str(), "test/flash");
        assert_eq!(st.active_agent.read().name, "grow");
    }

    // Release turn 1 -> idle flush commits BOTH atomically without spawning any phantom turn!
    release1.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let st = ctrl1.session_state(Some(&sid1)).await.unwrap();
            if !is_root_conversation_active(&st.session)
                && st.current_model.read().as_str() == "test/pro"
                && st.active_agent.read().name == "reviewer"
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("idle flush must commit both staged model and agent");

    // Give any accidental phantom turn 150ms to surface, then assert strictly 1 turn!
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    {
        let st = ctrl1.session_state(Some(&sid1)).await.unwrap();
        let turns = st.session.turns(Some("main")).unwrap();
        assert_eq!(turns.len(), 1, "binding-only mid-turn switches must NOT spawn phantom turns");
        assert_eq!(seen_models1.lock().as_slice(), &["flash"]);
    }

    // Turn 2 must execute on `pro` with `REVIEWER_MARKER`!
    ctrl1
        .submit_prompt_for(Some(&sid1), vec![ContentPart::text("turn 2")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if seen_models1.lock().len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(seen_models1.lock().as_slice(), &["flash", "pro"]);
    assert!(seen_ins1.lock()[1].contains("REVIEWER_MARKER"));
    ctrl1.shutdown().await;

    // --- Case 2: Mid-turn model switch survives Esc cancel & staged Orchestrator blocks /agent ---
    let entered2 = Arc::new(tokio::sync::Notify::new());
    let release2 = Arc::new(tokio::sync::Notify::new());
    let seen_models2 = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let seen_ins2 = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let proto2 = Arc::new(GatedProtocol {
        gate_first: std::sync::atomic::AtomicBool::new(true),
        entered: Arc::clone(&entered2),
        release: Arc::clone(&release2),
        seen_models: Arc::clone(&seen_models2),
        seen_instructions: Arc::clone(&seen_ins2),
    });
    let ctrl2 = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto2));
    let snap2 = ctrl2
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid2 = snap2.session_id.clone();

    ctrl2
        .submit_prompt_for(Some(&sid2), vec![ContentPart::text("turn to cancel")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), entered2.notified())
        .await
        .unwrap();

    // Stage model switch + Orchestrator behavior while active!
    ctrl2
        .switch_model_for(Some(&sid2), "test/pro", Some(ReasoningEffort::High))
        .await
        .unwrap();
    ctrl2
        .switch_behavior_for(Some(&sid2), BehaviorId::Orchestrator)
        .await
        .unwrap();
    // Concurrent /agent switch must fail immediately because Orchestrator is staged!
    assert!(
        ctrl2.switch_agent_for(Some(&sid2), "reviewer").await.is_err(),
        "staged Orchestrator must reject foreground /agent switch"
    );

    // Cancel the running turn (Esc) — staged model & behavior MUST survive!
    ctrl2.cancel_turn_for(Some(&sid2), true).await.unwrap();
    release2.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let st = ctrl2.session_state(Some(&sid2)).await.unwrap();
            if !is_root_conversation_active(&st.session)
                && st.current_model.read().as_str() == "test/pro"
                && *st.behavior.read() == BehaviorId::Orchestrator
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("staged model and behavior must commit cleanly after turn cancel");

    // Next turn MUST actually run on `pro` (not stale `flash`)!
    ctrl2
        .submit_prompt_for(Some(&sid2), vec![ContentPart::text("after cancel")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if seen_models2.lock().len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(seen_models2.lock().as_slice(), &["flash", "pro"]);
    ctrl2.shutdown().await;
}

#[tokio::test]
async fn mid_turn_model_switch_applies_at_next_step_boundary_inside_same_turn() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MultiStepToolProtocol {
        step_idx: AtomicUsize,
        step1_entered: Arc<tokio::sync::Notify>,
        step1_release: Arc<tokio::sync::Notify>,
        seen_models: Arc<parking_lot::Mutex<Vec<String>>>,
        seen_efforts: Arc<parking_lot::Mutex<Vec<Option<String>>>>,
    }

    #[async_trait::async_trait]
    impl solaris_agent::Protocol for MultiStepToolProtocol {
        async fn stream(&self, req: Value) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let serialized = req.to_string();
            if serialized.contains("generating the session title") {
                return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                    "type": "result",
                    "text": "{\"session_title\":\"Step switch test\"}",
                    "stop": "stop",
                    "usage": {"input": 0, "output": 0}
                }))])));
            }
            let idx = self.step_idx.fetch_add(1, Ordering::SeqCst);
            let model = req
                .pointer("/model/id")
                .or_else(|| req.pointer("/payload/model"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let effort = req
                .pointer("/payload/reasoningEffort")
                .or_else(|| req.pointer("/payload/effort"))
                .or_else(|| req.pointer("/payload/reasoning/effort"))
                .or_else(|| req.pointer("/payload/reasoning_effort"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            self.seen_models.lock().push(model);
            self.seen_efforts.lock().push(effort);

            if idx == 0 {
                let entered = Arc::clone(&self.step1_entered);
                let release = Arc::clone(&self.step1_release);
                let s = futures::stream::unfold(Some((entered, release)), |state| async move {
                    let (e, r) = state?;
                    e.notify_waiters();
                    r.notified().await;
                    let list_args =
                        serde_json::to_string(&json!({"target_directory": "."})).unwrap();
                    Some((
                        Ok(json!({
                            "type": "result",
                            "text": "",
                            "toolCalls": [{
                                "id": "call_step1_ls",
                                "name": "list_dir",
                                "arguments": list_args
                            }],
                            "stop": "tools",
                            "usage": {"input": 10, "output": 5}
                        })),
                        None,
                    ))
                });
                return Ok(Box::pin(s));
            }

            Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({"type": "delta", "kind": "text", "text": "Step 2 finished on pro."})),
                Ok(json!({
                    "type": "result",
                    "text": "Step 2 finished on pro.",
                    "stop": "stop",
                    "usage": {"input": 10, "output": 5}
                })),
            ])))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let cfg_toml = r#"
[models]
default = "test/flash"

[ui]
permission_mode = "always-approve"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
reasoning_efforts = ["low", "medium", "high"]

[provider.test.models.pro]
display_name = "Pro"
context_window = 128000
reasoning_efforts = ["low", "medium", "high"]
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

    let step1_entered = Arc::new(tokio::sync::Notify::new());
    let step1_release = Arc::new(tokio::sync::Notify::new());
    let seen_models = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let seen_efforts = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let proto = Arc::new(MultiStepToolProtocol {
        step_idx: AtomicUsize::new(0),
        step1_entered: Arc::clone(&step1_entered),
        step1_release: Arc::clone(&step1_release),
        seen_models: Arc::clone(&seen_models),
        seen_efforts: Arc::clone(&seen_efforts),
    });
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let mut rx = ctrl.subscribe();
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("inspect workspace")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), step1_entered.notified())
        .await
        .expect("step 1 must enter protocol stream");

    // Mid-turn reversal `flash -> pro -> flash` before BoundaryCommit must emit
    // an immediate ModelChanged ack for `flash` so Pager doesn't wait forever.
    ctrl.switch_model_for(Some(&sid), "test/pro", Some(ReasoningEffort::Medium))
        .await
        .unwrap();
    ctrl.switch_model_for(Some(&sid), "test/flash", None)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && matches!(
                    &env.event,
                    RuntimeEvent::ModelChanged { model_id, effort: None, .. }
                        if model_id == "test/flash"
                )
            {
                break;
            }
        }
    })
    .await
    .expect("mid-turn reversal back to committed model must emit authoritative ModelChanged ack");

    // Now switch to `test/pro` (high) while step 1 is still active.
    ctrl.switch_model_for(Some(&sid), "test/pro", Some(ReasoningEffort::High))
        .await
        .unwrap();
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        assert_eq!(
            st.current_model.read().as_str(),
            "test/flash",
            "committed model must not mutate before BoundaryCommit"
        );
    }

    // Release step 1 -> tool executes -> BoundaryCommit applies `test/pro (high)` BEFORE step 2!
    step1_release.notify_waiters();

    let mut saw_mid_turn_model_changed_before_completed = false;
    let mut saw_turn_completed = false;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !saw_turn_completed {
            if let Ok(env) = rx.recv().await {
                match env.event {
                    RuntimeEvent::ModelChanged {
                        model_id, effort, ..
                    } if model_id == "test/pro" && effort == Some(ReasoningEffort::High) => {
                        if !saw_turn_completed {
                            saw_mid_turn_model_changed_before_completed = true;
                        }
                    }
                    RuntimeEvent::TurnCompleted { .. } => {
                        saw_turn_completed = true;
                    }
                    _ => {}
                }
            }
        }
    })
    .await
    .expect("turn 1 must complete after step 2");

    assert!(
        saw_mid_turn_model_changed_before_completed,
        "ModelChanged for test/pro (high) must arrive at step boundary BEFORE TurnCompleted"
    );
    assert_eq!(
        seen_models.lock().as_slice(),
        &["flash", "pro"],
        "step 2 inside the SAME turn must run on `pro`"
    );
    assert_eq!(
        seen_efforts.lock().as_slice(),
        &[None, Some("high".to_owned())],
        "step 2 inside the SAME turn must carry `high` effort"
    );

    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        assert_eq!(
            st.session.turns(Some("main")).unwrap().len(),
            1,
            "step-boundary steer must NOT spawn a phantom second turn"
        );
        assert_eq!(st.current_model.read().as_str(), "test/pro");
        assert_eq!(*st.current_effort.read(), Some(ReasoningEffort::High));
    }

    ctrl.shutdown().await;
}

#[tokio::test]
async fn permission_downgrade_clears_session_edits_and_subagent_profiles_enforce_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let cfg_toml = r#"
[models]
default = "test/flash"

[ui]
permission_mode = "always-approve"

[subagents]
permission_mode = "ask"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
    assert_eq!(cfg.permission_mode, PermissionMode::AlwaysApprove);
    assert_eq!(cfg.subagent_permission_mode, Some(PermissionMode::Ask));

    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            cli_disallowed_tools: Some(vec!["run_terminal_command".to_owned()]),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // 1. Permission downgrade to Ask clears `allow_all_edits_in_session`.
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        *st.gate.allow_all_edits_in_session.write() = true;
    }
    ctrl.set_permission_mode_for(Some(&sid), PermissionMode::Ask)
        .await
        .unwrap();
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        assert!(!*st.gate.allow_all_edits_in_session.read());
        assert_eq!(*st.gate.permission_mode.read(), PermissionMode::Ask);
        assert_eq!(
            *st.gate.subagent_permission_mode.read(),
            Some(PermissionMode::Ask)
        );
    }

    // 2. Subagent profiles strip ROOT_ONLY_CONTROL_TOOLS, honor CLI `--disallowed-tools`,
    //    and keep `explore` read-only without dynamic `mcp:*` or inherited skills.
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let profiles = build_runtime_profiles(
            "grow",
            st.primary_presets.read().clone(),
            &st.subagent_entries.read(),
            "test/flash",
            &ctrl.config_snapshot(),
            &st.live_models.read(),
            &st.all_tool_names,
            &st.read_only_tool_names,
            &st.serial_tool_names,
            st.cli_tools.as_deref(),
            st.cli_disallowed_tools.as_deref(),
            None,
            Some(solaris_agent::KnowledgeOptions {
                static_text: None,
                default_skills: Vec::new(),
                allowed_skills: vec!["*".to_owned()],
                disclosure: solaris_agent::SkillDisclosureMode::Auto,
                catalog_budget_tokens: Some(4096),
            }),
            None,
            Arc::clone(&st.hooks),
            Arc::clone(&st.draft_queue),
            Arc::clone(&st.goal),
            Arc::clone(&st.meta),
            Arc::clone(&st.gate),
            ctrl.event_tx.scoped(&sid),
        )
        .unwrap();

        let root_prof = profiles
            .iter()
            .find(|p| p.id == DEFAULT_ROOT_PROFILE_ID)
            .expect("grow root profile");
        assert!(
            root_prof
                .context
                .as_ref()
                .and_then(|c| c.compaction.as_ref())
                .is_some(),
            "root profile must enable Solaris automatic compaction"
        );
        assert_eq!(
            root_prof.limits.model_retry,
            Some(ctrl.config_snapshot().model_retry.to_solaris_options()),
            "root profile must configure resilient Solaris ModelRetryOptions"
        );
        assert_eq!(
            root_prof.limits.stream_idle_timeout_ms,
            ctrl.config_snapshot().stream_idle_timeout_ms,
            "root profile must configure stream_idle_timeout_ms"
        );
        let coder = profiles.iter().find(|p| p.id == "coder").expect("coder profile");
        assert_eq!(
            coder.limits.model_retry,
            Some(ctrl.config_snapshot().model_retry.to_solaris_options()),
            "subagent profile must inherit resilient Solaris ModelRetryOptions"
        );
        assert_eq!(
            coder.limits.stream_idle_timeout_ms,
            ctrl.config_snapshot().stream_idle_timeout_ms,
            "subagent profile must inherit stream_idle_timeout_ms"
        );
        assert!(
            coder
                .context
                .as_ref()
                .and_then(|c| c.compaction.as_ref())
                .is_some(),
            "subagent profiles must enable Solaris automatic compaction"
        );
        assert!(
            root_prof
                .context
                .as_ref()
                .and_then(|c| c.compaction.as_ref())
                .is_some_and(|c| c.tools_mode.is_none()),
            "compaction must leave tools_mode unset so Solaris inherits main tools for prompt cache"
        );
        for forbidden in ROOT_ONLY_CONTROL_TOOLS {
            assert!(
                !coder.tools.iter().any(|t| t == forbidden),
                "coder must NOT mount root-only tool '{forbidden}'"
            );
        }
        assert!(
            !coder.tools.iter().any(|t| t == "run_terminal_command"),
            "CLI --disallowed-tools must filter child profiles too"
        );

        let explore = profiles.iter().find(|p| p.id == "explore").expect("explore profile");
        assert!(
            explore.tool_pool.is_none(),
            "read-only explore profile must NOT mount dynamic mcp:*"
        );
        assert!(
            explore.knowledge.is_none(),
            "explore profile with inheritSkills=false must NOT receive skills knowledge"
        );
    }

    ctrl.shutdown().await;
}

#[tokio::test]
async fn goal_reads_follow_session_state_for_existing_and_new_children() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let cfg = RuntimeConfig::from_toml(
        toml::from_str(
            r#"
[provider.test]
api_backend = "chat_completions"
[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
[provider.test.models.flash]
display_name = "Flash"
"#,
        )
        .unwrap(),
        Some(ws.path()),
    )
    .unwrap();
    let ctrl = RuntimeController::new(
        ws.path().to_owned(),
        Some(home.path().to_owned()),
        cfg,
        Some(ScriptedProtocol::new(vec![])),
    );
    let snap = ctrl.new_session(NewSessionParams::default()).await.unwrap();
    assert!(!snap.available_tools.iter().any(|t| t == "get_goal"));
    let sid = snap.session_id;
    let offers = |child: &solaris_agent::ConversationHandle, name: &str| {
        child.list_tools(None).unwrap().iter().any(|tool| {
            tool.name == name
                && matches!(tool.status, ToolStatus::Active | ToolStatus::Deferred)
        })
    };
    let explore = || {
        let mut opts = solaris_agent::CreateConversationOptions::new("explore");
        opts.parent_id = Some("main".to_owned());
        opts
    };
    {
        let st = ctrl.require_active().await.unwrap();
        let children = st.session.conversations();
        let child = children.create(explore()).await.unwrap();
        assert!(!offers(&child, "get_goal"));
        ctrl.set_tool_override_for(None, "get_goal", TriStateOverride::Enabled)
            .await
            .unwrap();
        assert!(!offers(&child, "get_goal"));
        let mut goal = GoalState::new("Review the change", None);
        goal.status = GoalStatus::Paused;
        ctrl.set_goal(Some(goal)).await.unwrap();
        assert!(offers(&child, "get_goal"));
        assert!(!offers(&child, "create_goal"));
        assert!(!offers(&child, "update_goal"));
        let second = children.create(explore()).await.unwrap();
        assert!(offers(&second, "get_goal"));
    }
    ctrl.close_session(&sid, "test").await;
    let restored = ctrl.load_session(&sid).await.unwrap();
    assert!(restored.available_tools.iter().any(|t| t == "get_goal"));
    {
        let st = ctrl.require_active().await.unwrap();
        let child = st.session.conversations().create(explore()).await.unwrap();
        ctrl.set_goal(None).await.unwrap();
        assert!(!offers(&child, "get_goal"));
    }
    ctrl.close_session(&sid, "test").await;
    let restored = ctrl.load_session(&sid).await.unwrap();
    assert!(!restored.available_tools.iter().any(|t| t == "get_goal"));
    {
        let st = ctrl.require_active().await.unwrap();
        let child = st.session.conversations().create(explore()).await.unwrap();
        ctrl.set_tool_override_for(None, "get_goal", TriStateOverride::Disabled)
            .await
            .unwrap();
        ctrl.set_goal(Some(GoalState::new("New goal", None)))
            .await
            .unwrap();
        assert!(!offers(&child, "get_goal"));
    }
    ctrl.shutdown().await;
}

#[tokio::test]
async fn behavior_guards_goal_pause_and_wakeup() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let cfg_toml = r#"
[models]
default = "test/flash"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let mut rx = ctrl.subscribe();
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();
    let init_avail = snap
        .behavior_availability
        .expect("initial snapshot must include versioned behavior availability");
    assert!(init_avail.revision >= 1);

    // 1. Switching to Goal and back to Normal pauses an Active Goal.
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Goal)
        .await
        .unwrap();

    // 2. Switching away from Goal automatically pauses an Active Goal.
    ctrl.set_goal_for(Some(&sid), Some(GoalState::new("Ship feature A", None)))
        .await
        .unwrap();
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Normal)
        .await
        .unwrap();
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let g = st.goal.read().clone().expect("goal should remain persisted");
        assert_eq!(g.status, GoalStatus::Paused);
        assert_eq!(g.summary.as_deref(), Some("Paused on behavior switch"));
        assert_eq!(
            st.meta.read().goal_state.as_ref().map(|m| m.status),
            Some(GoalStatus::Paused)
        );
    }

    // 3. Idle `/goal set` switches to Goal and immediately wakes `main`.
    let set_msg = ctrl
        .execute_goal_slash_for(Some(&sid), "set Verify tests pass")
        .await
        .unwrap();
    assert!(set_msg.contains("Verify tests pass"));
    let mut seen_events = Vec::new();
    let waited = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Ok(env) => {
                    let matched = matches!(
                        env.event,
                        RuntimeEvent::TurnCompleted { ref conversation_id, .. }
                            if conversation_id == "main"
                    );
                    seen_events.push(format!("{:?}", env.event));
                    if matched {
                        break;
                    }
                }
                Err(err) => {
                    seen_events.push(format!("ERR({err:?})"));
                    break;
                }
            }
        }
    })
    .await;
    if waited.is_err() {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        panic!(
            "idle /goal set must wake main and run a turn; turns={:?} events={:?}",
            st.session.turns(Some("main")),
            seen_events
        );
    }
    // Pause so idle continuation does not spin further.
    let _ = ctrl.execute_goal_slash_for(Some(&sid), "pause").await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        while is_root_conversation_active(&st.session) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // 4. Idle `/goal resume` switches back to Goal and immediately wakes `main`.
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Normal)
        .await
        .unwrap();
    let _ = ctrl.execute_goal_slash_for(Some(&sid), "resume").await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(env) = rx.recv().await
                && matches!(
                    env.event,
                    RuntimeEvent::TurnCompleted { ref conversation_id, .. }
                        if conversation_id == "main"
                )
            {
                break;
            }
        }
    })
    .await
    .expect("idle /goal resume must wake main and run a turn");
    let _ = ctrl.execute_goal_slash_for(Some(&sid), "clear").await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        while is_root_conversation_active(&st.session) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    ctrl.shutdown().await;
}

#[tokio::test]
async fn query_prompt_status_for_reports_live_running_and_terminal_states() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    std::fs::write(
        grow_home.join("config.toml"),
        r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
    )
    .unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
    assert!(cfg.validate_llm_configuration().is_ok());

    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // Fresh idle session with no turns reports Absent.
    assert_eq!(
        ctrl.query_prompt_status_for(Some(&sid), None).await,
        Some(PromptStatusSnapshot::Absent)
    );
    // Unknown session returns None.
    assert_eq!(
        ctrl.query_prompt_status_for(Some("missing-session"), None)
            .await,
        None
    );

    // After a completed turn, query_prompt_status_for reports Terminal("end_turn").
    ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("hello")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(PromptStatusSnapshot::Terminal { stop_reason, .. }) =
                ctrl.query_prompt_status_for(Some(&sid), None).await
            {
                assert_eq!(stop_reason, "end_turn");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("query_prompt_status_for must converge to Terminal(end_turn)");

    ctrl.shutdown().await;
}

#[tokio::test]
async fn rewind_session_rewinds_conversation_timeline_and_preserves_workspace_files() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("note.txt"), "v0\n").unwrap();

    std::fs::write(
        grow_home.join("config.toml"),
        r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
    )
    .unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let snap0 = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap0.session_id.clone();
    let start_point = snap0.safe_points[0].point_id.clone();

    ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("turn one")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(PromptStatusSnapshot::Terminal { .. }) =
                ctrl.query_prompt_status_for(Some(&sid), None).await
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    std::fs::write(ws.join("note.txt"), "v1\n").unwrap();

    let snap_conv = ctrl
        .rewind_session_for(Some(&sid), &start_point)
        .await
        .unwrap();
    assert_eq!(snap_conv.history.total_turns, 0);
    assert_eq!(std::fs::read_to_string(ws.join("note.txt")).unwrap(), "v1\n");
    assert!(!grow_home.join("state/checkpoints").exists());

    ctrl.shutdown().await;
}

#[tokio::test]
async fn rewind_conversation_clamps_goal_baseline_usage_for_post_rewind_accounting() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        grow_home.join("config.toml"),
        r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
    )
    .unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let snap0 = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap0.session_id.clone();
    let start_point = snap0.safe_points[0].point_id.clone();

    // Turn 1 consumes 15 tokens (10 input + 5 output).
    ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("pre-goal turn")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(PromptStatusSnapshot::Terminal { .. }) =
                ctrl.query_prompt_status_for(Some(&sid), None).await
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let baseline = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        read_goal_usage_totals(&st.session)
    };
    assert_eq!(baseline.total_tokens, 15);

    // Seed a Goal carrying an inflated baseline (e.g. from a forked/imported branch or stale snapshot > current ledger)
    // and verify `rewind_session_for` clamps baseline down to current session totals so post-rewind turns count immediately.
    let inflated_baseline = GoalUsageTotals {
        total_tokens: 500,
        input_unclassified_tokens: 400,
        output_tokens: 100,
        ..Default::default()
    };
    let mut goal = GoalState::new_with_baseline_usage(
        "Track tokens across rewind",
        None,
        inflated_baseline,
    );
    goal.status = GoalStatus::Paused;
    ctrl.set_goal_for(Some(&sid), Some(goal)).await.unwrap();

    let rewound_snap = ctrl
        .rewind_session_for(Some(&sid), &start_point)
        .await
        .unwrap();
    let rewound_goal = rewound_snap.goal.expect("goal must persist across rewind");
    assert_eq!(rewound_goal.baseline_tokens, 15);
    assert_eq!(rewound_goal.baseline_usage.total_tokens, 15);
    assert_eq!(rewound_goal.usage.total_tokens, 0);

    // Post-rewind turn consumes 15 tokens (cumulative 30) and must record 15 Goal tokens immediately.
    ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("post-rewind turn")], false)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(PromptStatusSnapshot::Terminal { .. }) =
                ctrl.query_prompt_status_for(Some(&sid), None).await
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let after_goal = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let totals = read_goal_usage_totals(&st.session);
        let mut g = st.goal.read().clone().unwrap();
        g.record_session_usage(&totals);
        g
    };
    assert_eq!(after_goal.usage.total_tokens, 15);

    ctrl.shutdown().await;
}

#[tokio::test]
async fn resume_preserves_permission_mode_edit_release_drains_and_turn_failed_pauses_goal() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("grow_home");
    let ws = dir.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    std::fs::write(
        home.join("config.toml"),
        r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
    )
    .unwrap();
    let mut cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    cfg.permission_mode = PermissionMode::Ask;
    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, Some(proto));

    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();
    assert_eq!(snap.permission_mode, PermissionMode::Ask);

    // 1. Switch to AlwaysApprove, close, and resume -> must stay AlwaysApprove (not global Ask).
    ctrl.set_permission_mode_for(Some(&sid), PermissionMode::AlwaysApprove)
        .await
        .unwrap();
    ctrl.close_session(&sid, "test_resume_perm").await;
    assert!(!ctrl.is_session_open(&sid).await);

    let reopened = ctrl.load_session(&sid).await.unwrap();
    assert_eq!(
        reopened.permission_mode,
        PermissionMode::AlwaysApprove,
        "resuming without explicit override must preserve saved meta.permission_mode"
    );
    assert!(ctrl.is_session_open(&sid).await);
    assert!(!ctrl.is_session_busy(&sid).await);

    // 2. A held draft in DraftQueue drains immediately when edit hold is released while idle.
    let draft_id = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let mut q = st.draft_queue.write();
        let item = q.enqueue("queued while finishing", vec![]);
        assert_eq!(q.hold_for_edit(&item.id, Some(item.version), "edit-hold-1"), Ok(1));
        item.id
    };
    assert!(
        ctrl.queue_release_edit_for(Some(&sid), &draft_id, "edit-hold-1")
            .await
            .unwrap()
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(PromptStatusSnapshot::Terminal { .. }) =
                ctrl.query_prompt_status_for(Some(&sid), None).await
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        ctrl.session_state(Some(&sid))
            .await
            .unwrap()
            .draft_queue
            .read()
            .is_empty(),
        "releasing edit hold while idle must drain the queued draft"
    );

    // 3. Root `turn_failed` pauses an active Goal and durably persists meta.goal_state!
    ctrl.set_goal_for(
        Some(&sid),
        Some(GoalState::new_with_baseline("Ship Wave B", Some(500), 100)),
    )
    .await
    .unwrap();
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let weak = Arc::downgrade(&st);
        let fail_ev = json!({
            "type": "turn_failed",
            "conversationId": "main",
            "turnId": "t-fail-1",
            "code": "context-overflow",
            "error": { "message": "context limit exceeded" }
        });
        let mut seen_subagents = HashSet::new();
        let ctrl_weak = Arc::downgrade(&ctrl);
        project_watch_event(
            &fail_ev,
            &weak,
            &ctrl_weak,
            &st.session,
            &st.draft_queue,
            &st.goal,
            &st.gate,
            &st.recap_gate,
            &ctrl.event_tx.scoped(&sid),
            &mut seen_subagents,
        )
        .await;
        let goal_now = st.goal.read().clone().expect("goal present");
        assert_eq!(goal_now.status, GoalStatus::Paused);
        assert!(
            goal_now
                .summary
                .as_deref()
                .unwrap_or_default()
                .contains("context limit exceeded")
        );
    }
    // Close and reopen to confirm the paused GoalState persisted durably to session metadata!
    ctrl.close_session(&sid, "verify_goal_persist").await;
    let reopened_after_fail = ctrl.load_session(&sid).await.unwrap();
    let persisted_goal = reopened_after_fail
        .goal
        .expect("goal should survive close + resume");
    assert_eq!(persisted_goal.status, GoalStatus::Paused);
    assert_eq!(persisted_goal.baseline_tokens, 100);

    ctrl.shutdown().await;
}

#[test]
fn subagent_description_strips_reminders_and_markdown_headings() {
    let raw = "<system-reminder>internal</system-reminder>\n## 排查 Antigravity 用量同步失败\n详细步骤说明";
    let desc = subagent_description_from_prompt(raw).expect("non-empty description");
    assert!(desc.starts_with("排查 Antigravity 用量同步失败"), "{desc}");
    assert!(!desc.contains("system-reminder"), "{desc}");
    assert!(!desc.starts_with('#'), "{desc}");
}

#[tokio::test]
async fn query_prompt_status_resolves_child_conversation_and_builds_subagent_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("grow-home");
    let ws = dir.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
[models]
default = "magpie/flash"

[provider.magpie]
api_backend = "chat_completions"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models.flash]
display_name = "Flash"
"#,
    )
    .unwrap();
    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, Some(proto));

    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // Create a real child conversation via Solaris ConversationsHandle::create and submit its initial prompt.
    let child_cid = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let mut opts = solaris_agent::CreateConversationOptions::new("explore");
        opts.parent_id = Some("main".to_owned());
        opts.metadata = Some(json!({
            "agentName": "explore",
            "cwd": ws.to_string_lossy(),
        }));
        let conv = st
            .session
            .conversations()
            .create(opts)
            .await
            .expect("create child conversation");
        conv.submit(
            "只读排查 Antigravity 用量同步失败原因\n请返回关键文件行号",
            None,
        )
        .await
        .expect("submit child initial prompt");
        conv.id().to_owned()
    };

    // Wait briefly for the child's scripted empty response / idle or running status, then assert
    // query_prompt_status_for resolves the child conversation ID (never `None` / Unavailable).
    let child_status = ctrl.query_prompt_status_for(Some(&child_cid), None).await;
    assert!(
        child_status.is_some(),
        "query_prompt_status_for must resolve open child conversation_id instead of returning None"
    );

    let entry = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        build_subagent_entry_by_id(&st.session, &st.gate, &child_cid, true)
            .expect("subagent entry")
    };
    assert_eq!(entry.conversation_id, child_cid);
    assert_eq!(entry.profile_id, "explore");
    assert!(
        entry
            .description
            .as_deref()
            .is_some_and(|d| d.contains("只读排查 Antigravity 用量同步失败原因")),
        "expected prompt-derived description, got {:?}",
        entry.description
    );
    assert!(
        entry
            .initial_prompt
            .as_deref()
            .is_some_and(|p| p.contains("请返回关键文件行号")),
        "expected full initial prompt, got {:?}",
        entry.initial_prompt
    );
    assert!(
        entry.model.as_deref().is_some_and(|m| !m.is_empty()),
        "expected model from activeBinding, got {:?}",
        entry.model
    );

    ctrl.shutdown().await;
}

#[test]
fn transcript_preserves_failures_when_a_model_reuses_a_call_id() {
    let messages = [
        json!({"role":"assistant","toolCalls":[{"id":"1","callRef":"first"}]}),
        json!({"role":"tool","callId":"1","callRef":"first","isError":true,"content":"failed"}),
        json!({"role":"assistant","toolCalls":[{"id":"1","callRef":"second"}]}),
        json!({"role":"tool","callId":"1","callRef":"second","content":"ok"}),
    ];
    let page = convert_raw_positions_to_transcript(&messages, &[0, 2], "child", None);
    assert!(page[0].tool_calls[0].is_error);
    assert_eq!(page[0].tool_calls[0].result_text.as_deref(), Some("failed"));
    assert_eq!(page[1].tool_calls[0].result_text.as_deref(), Some("ok"));
}

#[test]
fn extract_solaris_tool_io_parses_prepared_raw_arguments_and_receipt_json() {
    let observe_record = json!({
        "name": "conversation_observe",
        "rawArguments": r#"{"conversationIds":["conv_1","conv_2"],"wait":true}"#,
        "prepared": {"conversationIds": ["conv_1", "conv_2"], "wait": true},
        "receiptContent": r#"{"conversations":[{"conversationId":"conv_1","lifecycle":"idle"}]}"#,
    });
    assert_eq!(
        extract_tool_call_input(&observe_record),
        Some(json!({"conversationIds": ["conv_1", "conv_2"], "wait": true}))
    );
    assert_eq!(
        extract_tool_call_output(&observe_record),
        Some(json!({"conversations": [{"conversationId": "conv_1", "lifecycle": "idle"}]}))
    );

    let raw_only = json!({
        "name": "conversation_ask",
        "rawArguments": r#"{"targetId":"conv_1","question":"Found root cause?"}"#,
        "receiptContent": "plain text fallback",
    });
    assert_eq!(
        extract_tool_call_input(&raw_only),
        Some(json!({"targetId": "conv_1", "question": "Found root cause?"}))
    );
    assert_eq!(
        extract_tool_call_output(&raw_only),
        Some(json!("plain text fallback"))
    );

    let empty = json!({"name": "noop", "rawArguments": "", "receiptContent": ""});
    assert_eq!(extract_tool_call_input(&empty), None);
    assert_eq!(extract_tool_call_output(&empty), None);

    let tool_fact_envelope = json!({
        "callRef": "c1",
        "conversationId": "main",
        "turnId": "t1",
        "dispatchStarted": true,
        "status": "completed",
    });
    assert_eq!(extract_tool_call_output(&tool_fact_envelope), None);

    let recall_tool_slice = json!({
        "mode": "message_slice",
        "messageIndex": 14,
        "role": "tool",
        "name": "bash",
        "callId": "call_1",
        "callRef": "cr_1",
        "offset": 2048,
        "nextOffset": 6144,
        "totalBytes": 12288,
        "done": false,
        "text": "slice line",
    });
    assert_eq!(
        extract_tool_call_output(&recall_tool_slice),
        Some(recall_tool_slice.clone())
    );
    let projected_tool_slice = crate::project_recall_context(
        Some(&json!({"messageIndex": 14, "offset": 2048})),
        extract_tool_call_output(&recall_tool_slice).as_ref(),
    );
    assert_eq!(
        projected_tool_slice.completed_status,
        "2.0 KB–6.0 KB / 12.0 KB"
    );

    let recall_oversized_arg_slice = json!({
        "mode": "message_slice",
        "messageIndex": 13,
        "role": "assistant",
        "name": "edit",
        "callId": "call_edit_1",
        "callRef": "cr_edit_1",
        "oversized": true,
        "offset": 0,
        "nextOffset": 0,
        "totalBytes": 524288,
        "done": true,
        "text": "",
    });
    assert_eq!(
        extract_tool_call_output(&recall_oversized_arg_slice),
        Some(recall_oversized_arg_slice.clone())
    );
    let projected_arg_slice = crate::project_recall_context(
        Some(&json!({"messageIndex": 13, "callId": "call_edit_1"})),
        extract_tool_call_output(&recall_oversized_arg_slice).as_ref(),
    );
    assert_eq!(projected_arg_slice.completed_status, "Oversized arguments");

    let read_artifact_val = json!({
        "artifactRef": "p1.64188aa123456789",
        "text": "slice payload body",
        "nextOffset": 15432,
        "totalBytes": 26590,
        "done": false
    });
    assert_eq!(
        extract_tool_call_output(&read_artifact_val),
        Some(read_artifact_val.clone())
    );
    assert_eq!(
        extract_artifact_ref_from_value(&read_artifact_val).as_deref(),
        Some("p1.64188aa123456789")
    );
    assert_eq!(
        summarize_artifact_source_label(
            "run_terminal_command",
            Some(&json!({"command": "cargo test -p grow-runtime"}))
        ),
        "bash · cargo test -p grow-runtime"
    );
}

#[test]
fn explicit_child_title_and_goal_usage_delta_behave_cleanly() {
    assert_eq!(
        extract_explicit_child_title("Title: Verify L02 static fields\nInspect fixtures...").as_deref(),
        Some("Verify L02 static fields")
    );
    assert_eq!(
        extract_explicit_child_title("标题：核对 U03 宿主证据\n请只读检查").as_deref(),
        Some("核对 U03 宿主证据")
    );
    assert_eq!(
        extract_explicit_child_title("Run cargo test --no-fail-fast across workspace"),
        None
    );
    assert_eq!(
        subagent_description_from_prompt("Title: Audit OpenSpec ledger\nDetails...").as_deref(),
        Some("Audit OpenSpec ledger")
    );

    let baseline = GoalUsageTotals {
        total_tokens: 1000,
        input_cache_hit_tokens: 400,
        input_cache_miss_tokens: 500,
        input_unclassified_tokens: 0,
        output_tokens: 100,
    };
    let mut goal = GoalState::new_with_baseline_usage("Ship v3", None, baseline);
    let current = GoalUsageTotals {
        total_tokens: 2580,
        input_cache_hit_tokens: 1400,
        input_cache_miss_tokens: 800,
        input_unclassified_tokens: 0,
        output_tokens: 380,
    };
    assert!(goal.record_session_usage(&current));
    assert_eq!(goal.usage.total_tokens, 1580);
    assert_eq!(goal.usage.input_cache_hit_tokens, 1000);
    assert_eq!(goal.usage.input_cache_miss_tokens, 300);
    assert_eq!(goal.usage.output_tokens, 280);
    assert!(!goal.created_at.is_empty());
    assert!(!goal.updated_at.is_empty());
}

#[tokio::test]
async fn orchestrator_goal_set_preserves_orchestrator_behavior_and_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    let grow_home = tmp.path().join("home").join(".grow");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&grow_home).unwrap();
    let cfg_toml = r#"[models]
default = "test/flash"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&workspace)).unwrap();
    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(workspace.clone(), Some(grow_home), cfg, Some(proto));
    let mut rx = ctrl.subscribe();
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(workspace),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            behavior: Some(BehaviorId::Orchestrator),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id;

    ctrl.execute_goal_slash_for(Some(&sid), "set Drive OpenSpec tasks via subagents")
        .await
        .unwrap();
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        assert_eq!(
            *st.behavior.read(),
            BehaviorId::Orchestrator,
            "/goal set while in Orchestrator must preserve BehaviorId::Orchestrator"
        );
        assert_eq!(st.meta.read().behavior, BehaviorId::Orchestrator);
        assert_eq!(
            st.goal.read().as_ref().map(|g| g.status),
            Some(GoalStatus::Active)
        );
    }

    // Wait for turn completion and verify live UsageUpdated event emitted.
    let mut saw_usage_updated = false;
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(env) = rx.recv().await {
                if matches!(env.event, RuntimeEvent::UsageUpdated(_)) {
                    saw_usage_updated = true;
                }
                if matches!(
                    env.event,
                    RuntimeEvent::TurnCompleted { ref conversation_id, .. }
                        if conversation_id == "main"
                ) {
                    break;
                }
            }
        }
    })
    .await;
    let _ = ctrl.execute_goal_slash_for(Some(&sid), "pause").await.unwrap();
    assert!(
        saw_usage_updated,
        "expected RuntimeEvent::UsageUpdated during Goal turn"
    );
    // Behavior remains Orchestrator even after pausing Goal.
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        assert_eq!(*st.behavior.read(), BehaviorId::Orchestrator);
    }
    ctrl.shutdown().await;
}

#[test]
fn solaris_v0_12_tool_lifecycle_schedule_and_error_classification() {
    let queued = json!({
        "type": "tool",
        "callRef": "call:req1:0",
        "callId": "call_abc",
        "name": "bash",
        "status": "running",
        "dispatchStarted": false,
        "rawArguments": "{\"command\":\"cargo test\"}",
        "schedule": {"batchRef": "req1", "ack": "queued"}
    });
    let sched = parse_tool_call_schedule(&queued).expect("schedule parsed");
    assert_eq!(sched.batch_ref, "req1");
    assert_eq!(sched.ack.as_deref(), Some("queued"));
    assert!(!sched.delivered);
    assert_eq!(
        classify_tool_call_lifecycle(&queued, Some(&sched)),
        ToolCallLifecycle::Queued
    );
    assert_eq!(
        extract_tool_call_input(&queued),
        Some(json!({"command": "cargo test"}))
    );

    let awaiting = json!({
        "type": "tool",
        "name": "ask_user",
        "status": "running",
        "dispatchStarted": true,
        "interactionId": "int_42"
    });
    assert_eq!(
        classify_tool_call_lifecycle(&awaiting, None),
        ToolCallLifecycle::AwaitingApproval
    );

    let bg = json!({
        "type": "tool",
        "status": "backgrounded",
        "dispatchStarted": true
    });
    assert_eq!(
        classify_tool_call_lifecycle(&bg, None),
        ToolCallLifecycle::Backgrounded
    );

    let unrun = json!({
        "type": "tool",
        "status": "not-executed"
    });
    assert_eq!(
        classify_tool_call_lifecycle(&unrun, None),
        ToolCallLifecycle::Cancelled
    );

    let uncertain = json!({
        "type": "tool",
        "status": "failed",
        "errorCode": "tool-timeout",
        "effectUncertain": true
    });
    assert_eq!(
        classify_tool_call_lifecycle(&uncertain, None),
        ToolCallLifecycle::Failed
    );
    let host_error = solaris_agent::Error::new("tool-execution-failed", 500)
        .with_details(json!({"message": "Late failure"}));
    assert_eq!(
        extract_tool_error_text(&uncertain, Some(&host_error)).as_deref(),
        Some("tool-timeout (effect uncertain)")
    );
    let cancelled = json!({"status": "cancelled", "errorCode": "cancelled"});
    assert_eq!(
        extract_tool_error_text(&cancelled, Some(&host_error)).as_deref(),
        Some("cancelled")
    );

    let detailed_err = json!({
        "type": "tool",
        "status": "failed",
        "errorCode": "tool-execution-failed",
        "error": {
            "code": "tool-execution-failed",
            "details": {
                "tool": "read_file",
                "message": "No such file or directory: handoffs.md"
            }
        }
    });
    assert_eq!(
        extract_tool_error_text(&detailed_err, None).as_deref(),
        Some("No such file or directory: handoffs.md")
    );

    let tf_details = json!({
        "type": "turn_failed",
        "code": "transport",
        "error": {
            "code": "transport",
            "message": "transport",
            "details": {
                "source": "stream-read-exception",
                "elapsedMs": 5969
            }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&tf_details, "transport"),
        "stream-read-exception, 6.0s"
    );
    let tf_overflow = json!({
        "type": "turn_failed",
        "code": "context-overflow",
        "error": {
            "code": "context-overflow",
            "message": "context-overflow",
            "details": {
                "estimatedInputTokens": 480000,
                "availableInputTokens": 458616
            }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&tf_overflow, "context-overflow"),
        "480000 > 458616 input tokens"
    );

    let delivered = json!({
        "type": "tool",
        "status": "succeeded",
        "schedule": {"batchRef": "req1", "ack": "running", "delivered": true}
    });
    let d_sched = parse_tool_call_schedule(&delivered).expect("delivered schedule");
    assert!(d_sched.delivered);
    assert_eq!(
        classify_tool_call_lifecycle(&delivered, Some(&d_sched)),
        ToolCallLifecycle::Completed
    );
}

#[test]
fn approved_edit_with_retained_interaction_id_runs_after_dispatch() {
    let mut edit = json!({
        "type": "tool",
        "name": "search_replace",
        "status": "running",
        "dispatchStarted": false,
        "interactionId": "approval-1",
        "schedule": { "batchRef": "batch-1", "ack": "queued" }
    });
    let schedule = parse_tool_call_schedule(&edit);
    assert_eq!(
        classify_tool_call_lifecycle(&edit, schedule.as_ref()),
        ToolCallLifecycle::AwaitingApproval
    );

    edit["dispatchStarted"] = json!(true);
    assert_eq!(
        classify_tool_call_lifecycle(&edit, schedule.as_ref()),
        ToolCallLifecycle::Running
    );

    edit["status"] = json!("failed");
    assert_eq!(
        classify_tool_call_lifecycle(&edit, schedule.as_ref()),
        ToolCallLifecycle::Failed
    );
}

#[tokio::test]
async fn solaris_v0_12_binding_only_followup_has_no_ghost_turn_and_resume_is_send() {
    fn assert_send<F: std::future::Future + Send>(_: F) {}

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    let grow_home = tmp.path().join("home").join(".grow");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&grow_home).unwrap();
    let cfg_toml = r#"[models]
default = "test/flash"

[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.flash]
display_name = "Flash"
context_window = 64000
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&workspace)).unwrap();
    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(workspace.clone(), Some(grow_home), cfg, Some(proto));
    let mut rx = ctrl.subscribe();
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(workspace),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id;
    assert!(
        snap.context.used > 0,
        "new Solaris session context snapshot must read non-zero estimatedInputTokens, got {:?}",
        snap.context
    );
    assert_eq!(snap.context.total, 64_000);

    // Compile-time check that Solaris v0.12.0 Session::resume is Send across await points.
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let sess = Arc::clone(&st.session);
        let _check = move || {
            let s = Arc::clone(&sess);
            assert_send(async move {
                let _ = s.resume(Some("main")).await;
            });
        };
    }

    // Switching behavior on an idle session uses binding-only `followUp`; Solaris v0.12.0
    // must update the binding without starting any ghost turn, while immediately publishing
    // a refreshed `ContextUpdated` event.
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Plan)
        .await
        .unwrap();
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Orchestrator)
        .await
        .unwrap();

    let mut saw_ghost_turn = false;
    let mut saw_context_updated = false;
    let _ = tokio::time::timeout(std::time::Duration::from_millis(250), async {
        while let Ok(env) = rx.recv().await {
            if matches!(env.event, RuntimeEvent::TurnStarted { .. }) {
                saw_ghost_turn = true;
                break;
            }
            if let RuntimeEvent::ContextUpdated(ctx) = env.event
                && ctx.used > 0
                && ctx.total == 64_000
            {
                saw_context_updated = true;
            }
        }
    })
    .await;
    assert!(
        !saw_ghost_turn,
        "binding-only followUp directives on idle session must not spawn ghost TurnStarted"
    );
    assert!(
        saw_context_updated,
        "binding switch must publish refreshed ContextUpdated with estimatedInputTokens"
    );
    ctrl.shutdown().await;
}

#[test]
fn parse_context_budget_reads_estimated_input_tokens_and_threshold() {
    let budget = json!({
        "model": "magpie/gpt-6.2-sol",
        "contextTokens": 475_000,
        "estimatedInputTokens": 18_420,
        "availableInputTokens": 458_616,
        "softTriggerTokens": 343_962,
        "blockingTriggerTokens": 435_685,
    });
    let info = parse_context_budget(&budget);
    assert_eq!(info.used, 18_420);
    assert_eq!(info.total, 475_000);
    assert_eq!(info.free_tokens, 475_000 - 18_420);
    assert_eq!(info.usage_pct, 4);
    assert_eq!(info.auto_compact_threshold_percent, 72);

    let empty = parse_context_budget(&Value::Null);
    assert_eq!(empty.used, 0);
    assert_eq!(empty.total, 200_000);
    assert_eq!(
        empty.auto_compact_threshold_percent,
        crate::types::DEFAULT_AUTO_COMPACT_THRESHOLD_PERCENT
    );
}

#[test]
fn format_turn_failed_watch_message_parses_solaris_v0_13_structured_details() {
    let transport_ev = json!({
        "type": "turn_failed",
        "code": "transport",
        "details": {
            "transport": {
                "source": "stream-read-exception",
                "elapsedMs": 6120,
                "bytes": 4820
            }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&transport_ev, "transport"),
        "stream-read-exception, 4820 B, 6.1s"
    );

    let http_5xx_ev = json!({
        "type": "turn_failed",
        "code": "transport",
        "error": {
            "message": "transport",
            "details": {
                "transport": {
                    "source": "http-5xx",
                    "status": 502,
                    "elapsedMs": 420
                }
            }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&http_5xx_ev, "transport"),
        "http-5xx, HTTP 502, 420ms"
    );

    let rate_limit_ev = json!({
        "type": "turn_failed",
        "code": "rate-limit",
        "details": { "status": 429, "retryAfterMs": 2000 }
    });
    assert_eq!(
        format_turn_failed_watch_message(&rate_limit_ev, "rate-limit"),
        "HTTP 429, retry after 2s"
    );

    let idle_ev = json!({
        "type": "turn_failed",
        "code": "stream-idle-timeout",
        "details": { "limit": 60000, "elapsedMs": 60012 }
    });
    assert_eq!(
        format_turn_failed_watch_message(&idle_ev, "stream-idle-timeout"),
        "limit 60s, 60.0s"
    );

    let incomplete_ev = json!({
        "type": "turn_failed",
        "code": "incomplete-stream",
        "details": { "elapsedMs": 3200, "bytes": 1024 }
    });
    assert_eq!(
        format_turn_failed_watch_message(&incomplete_ev, "incomplete-stream"),
        "1024 B, 3.2s"
    );

    let invalid_ev = json!({
        "type": "turn_failed",
        "code": "invalid-stream",
        "details": { "status": 200, "code": "unexpected-content-type" }
    });
    assert_eq!(
        format_turn_failed_watch_message(&invalid_ev, "invalid-stream"),
        "HTTP 200, unexpected-content-type"
    );

    let invalid_reason_ev = json!({
        "type": "turn_failed",
        "code": "invalid-stream",
        "details": { "reason": "conflicting-tool-identity" }
    });
    assert_eq!(
        format_turn_failed_watch_message(&invalid_reason_ev, "invalid-stream"),
        "conflicting-tool-identity"
    );

    let upstream_ev = json!({
        "type": "turn_failed",
        "code": "model-error",
        "details": { "upstream": { "type": "overloaded_error" } }
    });
    assert_eq!(
        format_turn_failed_watch_message(&upstream_ev, "model-error"),
        "overloaded_error"
    );

    let refusal_ev = json!({
        "type": "turn_failed",
        "code": "model-error",
        "details": { "upstream": { "type": "refusal" } }
    });
    assert_eq!(
        format_turn_failed_watch_message(&refusal_ev, "model-error"),
        "refusal"
    );
}

#[tokio::test]
async fn single_logical_provider_uses_solaris_v0_14_per_model_overrides_and_canonical_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("grow-home");
    let ws = dir.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
[models]
default = "magpie/gpt-6.2-sol"

[provider.deepseek]
api_backend = "chat_completions"

[provider.deepseek.options]
base_url = "http://127.0.0.1:9/v1"

[provider.deepseek.models.deepseek-flash]
name = "DeepSeek Flash"
context_window = 128000

[provider.magpie]
api_backend = "responses"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"
extra_headers = { "X-Router" = "magpie-default" }

[provider.magpie.models.claude-opus-5-5]
name = "Claude Opus 5.5"
model = "agy-cli/claude-opus-5-5"
api_backend = "messages"
context_window = 1000000

[provider.magpie.models."gpt-6.2-sol"]
name = "GPT-6.2 Sol"
model = "codex/gpt-6.2-sol"
context_window = 475000

[provider.magpie.models."grok-4.7-fast"]
name = "Grok 4.7 Fast"
model = "grok/grok-4.7-build-fast@500k"
context_window = 500000

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "low"
label = "Low"

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "high"
label = "High"
default = true

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "xhigh"
label = "X-High"

[provider.magpie.models.custom-chat]
name = "Custom Chat"
api_backend = "chat_completions"
base_url = "http://127.0.0.1:10/v1"
extra_headers = { "X-Custom" = "yes" }
context_window = 128000
"#,
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let defaults = cfg.provider_default_groups();
    let providers = build_runtime_providers(&cfg.models, &defaults);
    // Strictly one logical Solaris provider per `[provider.<id>]` (no synthetic `--` splits).
    assert_eq!(providers.len(), 2);
    let ds_prov = providers
        .iter()
        .find(|p| p["id"] == "deepseek")
        .expect("deepseek provider");
    let ds_model = &ds_prov["models"][0];
    for override_key in ["type", "auth", "baseUrl", "endpoint", "outputLimitField"] {
        assert!(
            ds_model.get(override_key).is_none(),
            "single-protocol provider must not emit override key {override_key}"
        );
    }

    let magpie_prov = providers
        .iter()
        .find(|p| p["id"] == "magpie")
        .expect("magpie logical provider");
    assert_eq!(magpie_prov["type"], "openai-responses");
    assert_eq!(magpie_prov["auth"]["scheme"], "bearer");
    assert_eq!(
        magpie_prov["endpoint"]["headers"]["X-Router"],
        "magpie-default"
    );
    let magpie_models = magpie_prov["models"].as_array().expect("models array");
    assert_eq!(magpie_models.len(), 4);

    let grok = magpie_models
        .iter()
        .find(|m| m["id"] == "grok-4.7-fast")
        .expect("grok model");
    for override_key in ["type", "auth", "baseUrl", "endpoint", "outputLimitField"] {
        assert!(
            grok.get(override_key).is_none(),
            "default-backend model must inherit provider defaults without {override_key}"
        );
    }

    let claude = magpie_models
        .iter()
        .find(|m| m["id"] == "claude-opus-5-5")
        .expect("claude model");
    assert_eq!(claude["type"], "anthropic-messages");
    assert_eq!(claude["auth"]["scheme"], "x-api-key");
    assert_eq!(claude["auth"]["credentialRef"], "magpie/claude-opus-5-5");
    assert!(claude.get("baseUrl").is_none());
    assert!(claude.get("endpoint").is_none());

    let custom = magpie_models
        .iter()
        .find(|m| m["id"] == "custom-chat")
        .expect("custom-chat model");
    assert_eq!(custom["type"], "chat-completions");
    assert_eq!(custom["baseUrl"], "http://127.0.0.1:10/v1");
    assert_eq!(custom["endpoint"]["headers"]["X-Custom"], "yes");
    assert!(custom["endpoint"].get("url").is_none());

    let proto = ScriptedProtocol::new(vec![]);
    let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, Some(proto));
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // Switching main to BOTH default-backend and override-backend models uses canonical keys.
    ctrl.switch_model_for(
        Some(&sid),
        "magpie/grok-4.7-fast",
        Some(ReasoningEffort::High),
    )
    .await
    .expect("switch to magpie/grok-4.7-fast must succeed");
    ctrl.switch_model_for(Some(&sid), "magpie/claude-opus-5-5", None)
        .await
        .expect("switch to magpie/claude-opus-5-5 must succeed");

    // Spawning child conversations with canonical keys succeeds for BOTH protocols!
    let (grok_cid, claude_cid) = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let mut opts = solaris_agent::CreateConversationOptions::new("coder");
        opts.parent_id = Some("main".to_owned());
        opts.model = Some("magpie/grok-4.7-fast".to_owned());
        let conv = st
            .session
            .conversations()
            .create(opts)
            .await
            .expect("canonical magpie/grok-4.7-fast child spawn must succeed");

        let mut claude_opts = solaris_agent::CreateConversationOptions::new("coder");
        claude_opts.parent_id = Some("main".to_owned());
        claude_opts.model = Some("magpie/claude-opus-5-5".to_owned());
        let claude_conv = st
            .session
            .conversations()
            .create(claude_opts)
            .await
            .expect("canonical magpie/claude-opus-5-5 child spawn must succeed");
        (conv.id().to_owned(), claude_conv.id().to_owned())
    };

    let (grok_entry, claude_entry) = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        (
            build_subagent_entry_by_id(&st.session, &st.gate, &grok_cid, true)
                .expect("grok child entry"),
            build_subagent_entry_by_id(&st.session, &st.gate, &claude_cid, true)
                .expect("claude child entry"),
        )
    };
    assert_eq!(grok_entry.model.as_deref(), Some("magpie/grok-4.7-fast"));
    assert_eq!(claude_entry.model.as_deref(), Some("magpie/claude-opus-5-5"));
    ctrl.shutdown().await;
}

#[tokio::test]
async fn project_watch_event_emits_delta_attempt_metadata_and_attempt_retry() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("grow-home");
    let ws = dir.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = RuntimeConfig::from_toml(
        toml::from_str(
            r#"
[provider.test]
api_backend = "chat_completions"
[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
[provider.test.models.m1]
name = "Test Model"
context_window = 64000
"#,
        )
        .unwrap(),
        Some(&ws),
    )
    .unwrap();
    let ctrl = RuntimeController::new(
        ws.clone(),
        Some(home.clone()),
        cfg,
        Some(ScriptedProtocol::new(vec![])),
    );
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();
    let mut rx = ctrl.subscribe();
    let st = ctrl.session_state(Some(&sid)).await.unwrap();
    let weak = Arc::downgrade(&st);
    let ctrl_weak = Arc::downgrade(&ctrl);
    let mut seen = HashSet::new();

    let delta_ev = json!({
        "type": "delta",
        "conversationId": "main",
        "turnId": "t-1",
        "requestRef": "req-1",
        "attempt": 1,
        "kind": "text",
        "text": "partial"
    });
    project_watch_event(
        &delta_ev,
        &weak,
        &ctrl_weak,
        &st.session,
        &st.draft_queue,
        &st.goal,
        &st.gate,
        &st.recap_gate,
        &ctrl.event_tx.scoped(&sid),
        &mut seen,
    )
    .await;

    let retry_ev = json!({
        "type": "attempt_retry",
        "conversationId": "main",
        "turnId": "t-1",
        "requestRef": "req-1",
        "purpose": "turn",
        "model": "test/m1",
        "failedAttempt": 1,
        "nextAttempt": 2,
        "maxAttempts": 4,
        "delayMs": 750,
        "code": "transport",
        "hadDelta": true,
        "details": {
            "transport": {
                "source": "stream-read-exception",
                "elapsedMs": 6120,
                "bytes": 4820
            }
        }
    });
    project_watch_event(
        &retry_ev,
        &weak,
        &ctrl_weak,
        &st.session,
        &st.draft_queue,
        &st.goal,
        &st.gate,
        &st.recap_gate,
        &ctrl.event_tx.scoped(&sid),
        &mut seen,
    )
    .await;

    let ev1 = rx.try_recv().expect("delta event").event;
    match ev1 {
        RuntimeEvent::TextDelta {
            conversation_id,
            turn_id,
            request_ref,
            attempt,
            delta,
        } => {
            assert_eq!(conversation_id, "main");
            assert_eq!(turn_id, "t-1");
            assert_eq!(request_ref.as_deref(), Some("req-1"));
            assert_eq!(attempt, Some(1));
            assert_eq!(delta, "partial");
        }
        other => panic!("expected TextDelta, got {other:?}"),
    }

    let ev2 = rx.try_recv().expect("attempt_retry event").event;
    match ev2 {
        RuntimeEvent::AttemptRetry {
            conversation_id,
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
        } => {
            assert_eq!(conversation_id, "main");
            assert_eq!(turn_id.as_deref(), Some("t-1"));
            assert_eq!(request_ref, "req-1");
            assert_eq!(purpose, "turn");
            assert_eq!(model, "test/m1");
            assert_eq!(failed_attempt, 1);
            assert_eq!(next_attempt, 2);
            assert_eq!(max_attempts, 4);
            assert_eq!(delay_ms, 750);
            assert_eq!(code, "transport");
            assert!(had_delta);
            assert_eq!(
                detail.as_deref(),
                Some("stream-read-exception, 4820 B, 6.1s")
            );
        }
        other => panic!("expected AttemptRetry, got {other:?}"),
    }
    ctrl.shutdown().await;
}

#[tokio::test]
async fn switching_orchestrator_to_goal_bootstraps_goal_immediately_on_next_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.m1]
name = "Test Model"
context_window = 64000
max_tokens = 4096

[model]
default = "test/m1"
"#;
    let cfg = RuntimeConfig::from_toml(toml::from_str(cfg_toml).unwrap(), Some(&ws)).unwrap();
    let proto = ScriptedProtocol::new(vec![
        Ok(json!({ "text": "Working on goal.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "Paused continuation reply.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "Fresh goal reply.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
    ]);
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let mut rx = ctrl.subscribe();

    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // 1. Switch Orchestrator -> Goal with no active Goal yet.
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Orchestrator)
        .await
        .unwrap();
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Goal)
        .await
        .unwrap();
    while rx.try_recv().is_ok() {}

    // 2. Submitting the next user prompt immediately activates GoalState and emits GoalUpdated.
    ctrl.submit_prompt_for(
        Some(&sid),
        vec![ContentPart::text("Ship OpenSpec task 1 with full verification")],
        false,
    )
    .await
    .unwrap();

    let (state_goal, meta_goal) = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        (st.goal.read().clone(), st.meta.read().goal_state.clone())
    };
    let active_goal =
        state_goal.expect("prompt in Goal behavior must immediately activate GoalState");
    assert!(
        ctrl.active_session_tools()
            .await
            .unwrap()
            .iter()
            .any(|t| { t.name == "get_goal" && t.status == ToolStatus::Active })
    );
    assert_eq!(active_goal.status, GoalStatus::Active);
    assert_eq!(
        active_goal.objective,
        "Ship OpenSpec task 1 with full verification"
    );
    assert_eq!(
        meta_goal.as_ref().map(|g| g.objective.as_str()),
        Some("Ship OpenSpec task 1 with full verification")
    );

    let slash_status = ctrl.execute_goal_slash_for(Some(&sid), "status").await.unwrap();
    assert!(
        slash_status.contains("Goal (active): Ship OpenSpec task 1 with full verification"),
        "unexpected /goal status: {slash_status}"
    );

    let mut saw_goal_updated = false;
    while let Ok(env) = rx.try_recv() {
        if matches!(
            env.event,
            RuntimeEvent::GoalUpdated(Some(ref g))
                if g.status == GoalStatus::Active
                    && g.objective == "Ship OpenSpec task 1 with full verification"
        ) {
            saw_goal_updated = true;
        }
    }
    assert!(
        saw_goal_updated,
        "submit_prompt_for must emit RuntimeEvent::GoalUpdated immediately"
    );

    // Wait until main settles idle before testing Paused preservation.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            if !is_root_conversation_active(&st.session) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;

    // 3. A Paused Goal MUST NOT be overwritten or reactivated by a plain user prompt.
    ctrl.execute_goal_slash_for(Some(&sid), "pause")
        .await
        .unwrap();
    ctrl.submit_prompt_for(Some(&sid), vec![ContentPart::text("继续")], false)
        .await
        .unwrap();
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let g = st.goal.read().clone().expect("paused goal preserved");
        assert_eq!(g.status, GoalStatus::Paused);
        assert_eq!(g.objective, "Ship OpenSpec task 1 with full verification");
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let st = ctrl.session_state(Some(&sid)).await.unwrap();
            if !is_root_conversation_active(&st.session) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;

    // 4. After a previous Goal is Completed, a new prompt in Goal behavior starts a fresh Active Goal.
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        st.goal.write().as_mut().unwrap().status = GoalStatus::Completed;
    }
    ctrl.submit_prompt_for(
        Some(&sid),
        vec![ContentPart::text("Start second milestone")],
        false,
    )
    .await
    .unwrap();
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let g = st.goal.read().clone().expect("second goal bootstrapped");
    assert_eq!(g.status, GoalStatus::Active);
        assert_eq!(g.objective, "Start second milestone");
    }

    ctrl.shutdown().await;
}

#[tokio::test]
async fn load_session_heals_stale_model_bindings_for_main_and_closed_children() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    // 1. Create a session under a legacy split provider ID (`magpie--anthropic-messages/glm-5.4`)
    //    and also spawn + close a child conversation using a second soon-to-be-removed model.
    let legacy_cfg = RuntimeConfig::from_toml(
        toml::from_str(
            r#"
[models]
default = "magpie--anthropic-messages/glm-5.4"

[provider."magpie--anthropic-messages"]
api_backend = "messages"
[provider."magpie--anthropic-messages".options]
base_url = "http://127.0.0.1:9/v1"

[provider."magpie--anthropic-messages".models."glm-5.4"]
name = "GLM 5.4"
context_window = 1000000
reasoning_efforts = ["high", "max"]

[provider.removed]
api_backend = "chat_completions"
[provider.removed.options]
base_url = "http://127.0.0.1:9/v1"

[provider.removed.models.old-child]
name = "Old Child"
context_window = 128000
"#,
        )
        .unwrap(),
        Some(&ws),
    )
    .unwrap();

    let ctrl1 = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        legacy_cfg,
        Some(ScriptedProtocol::new(vec![])),
    );
    let created = ctrl1
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            effort_override: Some(ReasoningEffort::Max),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid_main_only = created.session_id.clone();

    // Second session also has a closed child holding a dead reference to `removed/old-child`.
    let created2 = ctrl1
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            effort_override: Some(ReasoningEffort::Max),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid_with_closed_child = created2.session_id.clone();
    {
        let st = ctrl1
            .session_state(Some(&sid_with_closed_child))
            .await
            .unwrap();
        let mut c_opts = solaris_agent::CreateConversationOptions::new("coder");
        c_opts.parent_id = Some("main".to_owned());
        c_opts.model = Some("removed/old-child".to_owned());
        let child = st.session.conversations().create(c_opts).await.unwrap();
        let _ = child.terminate().await.unwrap();
    }
    ctrl1.shutdown().await;

    // 2. Reopen BOTH sessions under the canonical v0.14.0 config (where
    //    `magpie--anthropic-messages/glm-5.4` became `magpie/glm-5.4` and `removed/old-child` is gone).
    let canonical_cfg = RuntimeConfig::from_toml(
        toml::from_str(
            r#"
[models]
default = "magpie/gpt-6.2-sol"

[provider.magpie]
api_backend = "responses"
[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"

[provider.magpie.models."gpt-6.2-sol"]
name = "GPT 6.2"
context_window = 475000

[provider.magpie.models."glm-5.4"]
name = "GLM 5.4"
api_backend = "messages"
context_window = 1000000
reasoning_efforts = ["high", "max"]
"#,
        )
        .unwrap(),
        Some(&ws),
    )
    .unwrap();

    let proto2 = ScriptedProtocol::new(vec![
        Ok(json!({ "text": "Resumed cleanly on canonical magpie/glm-5.4.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "Resumed cleanly with closed stale child.", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
    ]);
    let ctrl2 = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        canonical_cfg,
        Some(proto2),
    );

    // Session A: main-only stale key heals completely back to pure canonical surface.
    let snap_a = ctrl2.load_session(&sid_main_only).await.unwrap();
    assert_eq!(snap_a.model_state.current_model_id.as_str(), "magpie/glm-5.4");
    assert_eq!(
        snap_a.model_state.current_effort,
        Some(ReasoningEffort::Max),
        "compatible effort must be preserved across native BindingFallbackPolicy model healing"
    );
    assert_eq!(
        snap_a.context.total, 1_000_000,
        "context budget must reflect healed magpie/glm-5.4 window rather than 200K fallback"
    );
    {
        let st = ctrl2.session_state(Some(&sid_main_only)).await.unwrap();
        assert_eq!(
            st.session
                .view()
                .unwrap()
                .pointer("/implementation/compatible")
                .and_then(Value::as_bool),
            Some(true),
            "reopened session must be implementation-compatible after healing"
        );
        let main_model = st
            .session
            .conversation("main")
            .unwrap()
            .record()
            .unwrap()
            .pointer("/activeBinding/model")
            .and_then(Value::as_str)
            .map(str::to_owned);
        assert_eq!(main_model.as_deref(), Some("magpie/glm-5.4"));
        assert!(
            !st.live_models
                .read()
                .contains_key("magpie--anthropic-messages/glm-5.4"),
            "live surface must remain pure canonical without zombie bridge entries"
        );
    }
    ctrl2
        .submit_prompt_for(
            Some(&sid_main_only),
            vec![ContentPart::text("继续")],
            false,
        )
        .await
        .expect("submit after healing must succeed without implementation-incompatible");

    // Session B: closed child referencing removed model still heals main and accepts prompts!
    let snap_b = ctrl2.load_session(&sid_with_closed_child).await.unwrap();
    assert_eq!(snap_b.model_state.current_model_id.as_str(), "magpie/glm-5.4");
    assert_eq!(snap_b.context.total, 1_000_000);
    ctrl2
        .submit_prompt_for(
            Some(&sid_with_closed_child),
            vec![ContentPart::text("继续")],
            false,
        )
        .await
        .expect("submit with closed stale child must succeed without implementation-incompatible");

    ctrl2.shutdown().await;
}

#[tokio::test]
async fn solaris_v0_15_preserves_large_write_arguments_and_inlines_200k_tool_outputs() {
    // 1. Verify Solaris v0.15.0 adaptive 10% contextTokens output budget formula.
    assert_eq!(
        solaris_agent::resolve_single_tool_output_limit(Some(200_000), None),
        80_000
    );
    assert_eq!(
        solaris_agent::resolve_single_tool_output_limit(Some(128_000), None),
        51_200
    );
    assert_eq!(
        solaris_agent::resolve_single_tool_output_limit(Some(1_000_000), None),
        262_144
    );
    assert_eq!(
        solaris_agent::resolve_single_tool_output_limit(Some(8_000), None),
        8_192
    );
    assert_eq!(
        solaris_agent::resolve_single_tool_output_limit(None, None),
        65_536
    );

    struct RecordingProtocol {
        replies: parking_lot::Mutex<std::collections::VecDeque<solaris_agent::Result<Value>>>,
        requests: parking_lot::Mutex<Vec<Value>>,
    }

    #[async_trait::async_trait]
    impl Protocol for RecordingProtocol {
        async fn stream(
            &self,
            request: Value,
        ) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let last_msg = request
                .pointer("/payload/messages")
                .and_then(Value::as_array)
                .and_then(|msgs| msgs.last())
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str);
            if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                let text = r#"{"session_title":"v0.15.0 fidelity test"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": text})),
                    Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": { "input": 0, "output": 0 }
                    })),
                ])));
            }
            self.requests.lock().push(request);
            let mut next = self
                .replies
                .lock()
                .pop_front()
                .unwrap_or_else(|| {
                    Ok(json!({
                        "text": "done",
                        "stop": "stop",
                        "usage": { "input": 10, "output": 5 }
                    }))
                })?;
            if next.get("type").is_none() {
                next["type"] = json!("result");
            }
            let text = next["text"].as_str().unwrap_or("").to_owned();
            let mut events = Vec::new();
            if !text.is_empty() {
                events.push(Ok(json!({"type": "delta", "kind": "text", "text": text})));
            }
            events.push(Ok(next));
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let cfg = RuntimeConfig::from_toml(
        toml::from_str(
            r#"
[provider.magpie]
api_backend = "messages"

[provider.magpie.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.magpie.models."glm-5.4"]
name = "GLM 5.4"
context_window = 200000
"#,
        )
        .unwrap(),
        Some(&ws),
    )
    .unwrap();

    // Build a ~16 KiB source file (4x past the old 4,096-char argument truncation cliff
    // and 2x past the old 8,192-byte MODEL_OUTPUT_BYTES cliff, well inside 200K's 80,000 B budget).
    let mut big_poc = String::with_capacity(17_000);
    big_poc.push_str("#include <stdio.h>\n");
    for i in 0..320 {
        big_poc.push_str(&format!(
            "static const int line_{i:04} = {i}; // padding payload for v0.15.0 fidelity\n"
        ));
    }
    big_poc.push_str("int main(void) { puts(\"END_OF_POC_MARKER\"); return 0; }\n");
    assert!(big_poc.len() > 16_000, "fixture len = {}", big_poc.len());

    let write_args_str = json!({
        "file_path": "poc.c",
        "content": big_poc,
    })
    .to_string();
    let read_args_str = json!({
        "target_file": "poc.c",
    })
    .to_string();

    let proto = Arc::new(RecordingProtocol {
        replies: parking_lot::Mutex::new(
            vec![
                Ok(json!({
                    "text": "Writing poc.c",
                    "stop": "tools",
                    "toolCalls": [{
                        "id": "call_write_big",
                        "name": "write",
                        "arguments": write_args_str,
                    }],
                    "usage": { "input": 100, "output": 4000 }
                })),
                Ok(json!({
                    "text": "Reading back poc.c",
                    "stop": "tools",
                    "toolCalls": [{
                        "id": "call_read_big",
                        "name": "read_file",
                        "arguments": read_args_str,
                    }],
                    "usage": { "input": 4200, "output": 50 }
                })),
                Ok(json!({
                    "text": "Verified 16 KiB write and inline read.",
                    "stop": "stop",
                    "usage": { "input": 8500, "output": 20 }
                })),
            ]
            .into(),
        ),
        requests: parking_lot::Mutex::new(Vec::new()),
    });

    let ctrl = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        cfg,
        Some(proto.clone()),
    );
    let snap = ctrl
        .new_session(NewSessionParams {
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();
    ctrl.set_permission_mode_for(Some(&sid), PermissionMode::AlwaysApprove)
        .await
        .unwrap();

    ctrl.submit_prompt_for(
        Some(&sid),
        vec![ContentPart::text("Write and read back poc.c")],
        false,
    )
    .await
    .unwrap();

    // Wait for the multi-step turn to finish cleanly.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if !ctrl.is_session_busy(&sid).await
                && proto.requests.lock().len() >= 3
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("multi-step write+read turn must settle");

    // Verify disk write succeeded verbatim.
    assert_eq!(std::fs::read_to_string(ws.join("poc.c")).unwrap(), big_poc);

    let recorded = proto.requests.lock().clone();
    assert_eq!(recorded.len(), 3, "expected 3 sampling steps in the turn");

    // Step 2 & Step 3 requests must replay the full >16 KiB `write` arguments as valid JSON.
    for step_idx in [1usize, 2usize] {
        let msgs = recorded[step_idx]
            .pointer("/payload/messages")
            .and_then(Value::as_array)
            .expect("payload.messages");
        let write_call = msgs
            .iter()
            .filter_map(|m| m.get("toolCalls").and_then(Value::as_array))
            .flatten()
            .find(|tc| tc["id"].as_str() == Some("call_write_big"))
            .expect("replayed write tool call must exist");
        let raw_args = write_call["arguments"]
            .as_str()
            .expect("toolCalls[].arguments must be a JSON string");
        let parsed: Value = serde_json::from_str(raw_args)
            .expect("v0.15.0 must persist complete valid JSON without 4096-char slicing");
        assert_eq!(parsed["file_path"].as_str(), Some("poc.c"));
        assert_eq!(parsed["content"].as_str(), Some(big_poc.as_str()));
    }

    // Step 3 request must deliver the ~16 KiB `read_file` receipt inline without `artifactRef`.
    let step3_msgs = recorded[2]
        .pointer("/payload/messages")
        .and_then(Value::as_array)
        .unwrap();
    let read_receipt = step3_msgs
        .iter()
        .find(|m| {
            m["role"].as_str() == Some("tool")
                && m["callId"].as_str() == Some("call_read_big")
        })
        .expect("read_file tool receipt must be present in step 3");
    let receipt_content = read_receipt["content"].as_str().unwrap_or_default();
    assert!(
        receipt_content.contains("END_OF_POC_MARKER"),
        "200K model must inline ~16 KiB read_file output verbatim; got {} bytes",
        receipt_content.len()
    );
    assert!(
        !receipt_content.contains("artifactRef"),
        "~16 KiB output under 80,000 B budget must not externalize to artifactRef"
    );

    // Persisted transcript page replay also exposes the intact >16 KiB `write` arguments.
    let page = ctrl
        .read_messages_page(
            &sid,
            "main",
            HistoryPageQuery::Latest { limit: 20 },
            None,
        )
        .await
        .unwrap();
    let replayed_write = page
        .messages
        .iter()
        .flat_map(|m| m.tool_calls.iter())
        .find(|tc| tc.call_id == "call_write_big")
        .expect("replayed transcript must contain write tool call");
    let replayed_args: Value = match &replayed_write.arguments {
        Value::String(s) => serde_json::from_str(s).expect("valid JSON in transcript"),
        other => other.clone(),
    };
    assert_eq!(replayed_args["file_path"].as_str(), Some("poc.c"));
    assert_eq!(replayed_args["content"].as_str(), Some(big_poc.as_str()));

    ctrl.shutdown().await;
}

#[tokio::test]
async fn solaris_v0_16_invalid_stream_reason_propagates_to_turn_failed_event() {
    struct EmptyToolStopProtocol;

    #[async_trait::async_trait]
    impl solaris_agent::Protocol for EmptyToolStopProtocol {
        async fn stream(&self, request: Value) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let raw = request.to_string();
            if raw.contains("generating the session title") {
                let txt = r#"{"session_title":"v0.16.0 invalid-stream test"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                    Ok(json!({"type": "result", "text": txt, "stop": "stop", "usage": {"input": 1, "output": 1}})),
                ])));
            }
            // Solaris v0.16.0 rejects `stop == "tools"` with empty `toolCalls` using
            // closed-enum `invalid-stream { reason: "empty-tool-stop" }`.
            Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                "type": "result",
                "text": "",
                "stop": "tools",
                "toolCalls": [],
                "usage": {"input": 10, "output": 2}
            }))])))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("grow-home");
    let ws = dir.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
[models]
default = "openai/gpt-5"

[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "http://127.0.0.1:1/v1"
api_key = "sk-test"

[provider.openai.models."gpt-5"]
model = "gpt-5"
context_window = 200000
"#,
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let ctrl = RuntimeController::new(
        ws.clone(),
        Some(home.clone()),
        cfg,
        Some(Arc::new(EmptyToolStopProtocol)),
    );
    let mut rx = ctrl.subscribe();
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-v16-invalid-stream".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("trigger empty-tool-stop")], false)
        .await
        .unwrap();

    let mut failed: Option<(String, String)> = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            && let RuntimeEvent::TurnFailed { code, message, .. } = env.event
        {
            failed = Some((code, message));
            break;
        }
    }

    let (code, message) = failed.expect("expected RuntimeEvent::TurnFailed from Solaris v0.16.0");
    assert_eq!(code, "invalid-stream");
    assert_eq!(message, "empty-tool-stop");

    ctrl.shutdown().await;
}

#[test]
fn parse_task_board_items_extracts_rev_and_five_native_statuses() {
    let board = serde_json::json!({
        "rev": 7,
        "activeHeadline": "  Verify blocked task status  ",
        "items": [
            {"id": "t1", "title": "Pending step", "status": "pending"},
            {"id": "t2", "title": "Active step", "status": "in_progress"},
            {"id": "t3", "title": "Blocked step", "status": "blocked", "note": "waiting on API"},
            {"id": "t4", "title": "Done step", "status": "done"},
            {"id": "t5", "title": "Skipped step", "status": "skipped"}
        ]
    });
    let (rev, headline, items) = parse_task_board_items(&board);
    assert_eq!(rev, Some(7));
    assert_eq!(headline.as_deref(), Some("Verify blocked task status"));
    assert_eq!(items.len(), 5);
    assert_eq!(items[0].status, TodoStatus::Pending);
    assert_eq!(items[1].status, TodoStatus::InProgress);
    assert_eq!(items[2].status, TodoStatus::Blocked);
    assert_eq!(items[2].status.tag(), "[blocked]");
    assert!(
        items[2]
            .meta
            .as_ref()
            .and_then(|m| m.get("blocked"))
            .is_none(),
        "native TodoStatus::Blocked replaces the legacy meta.blocked flag"
    );
    assert_eq!(
        items[2]
            .meta
            .as_ref()
            .and_then(|m| m.get("note"))
            .and_then(Value::as_str),
        Some("waiting on API")
    );
    assert_eq!(items[3].status, TodoStatus::Completed);
    assert_eq!(items[4].status, TodoStatus::Cancelled);
}

#[tokio::test]
async fn snapshot_and_watch_project_per_conversation_task_boards_with_rev() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("grow-home");
    let ws = dir.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
[models]
default = "openai/gpt-5"

[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "http://127.0.0.1:1/v1"
api_key = "sk-test"

[provider.openai.models."gpt-5"]
model = "gpt-5"
context_window = 200000
"#,
    )
    .unwrap();

    struct TaskBoardMockProtocol;
    #[async_trait::async_trait]
    impl solaris_agent::Protocol for TaskBoardMockProtocol {
        async fn stream(
            &self,
            request: Value,
        ) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let raw = request.to_string();
            if raw.contains("generating the session title")
                || raw.contains("short title")
            {
                let txt = r#"{"session_title":"TaskBoard Snapshot Test"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![Ok(serde_json::json!({
                    "type": "result",
                    "text": txt,
                    "stop": "stop",
                    "usage": {"input": 1, "output": 1}
                }))])));
            }
            if !raw.contains("Inspect schema") {
                let args = serde_json::json!({
                    "action": "update",
                    "items": [
                        {"id": "1", "title": "Inspect schema", "status": "in_progress"},
                        {"id": "2", "title": "Waiting on upstream", "status": "blocked"}
                    ]
                })
                .to_string();
                return Ok(Box::pin(futures::stream::iter(vec![Ok(serde_json::json!({
                    "type": "result",
                    "stop": "tools",
                    "text": "",
                    "toolCalls": [{
                        "id": "call_tb_1",
                        "name": "task_board",
                        "arguments": args
                    }],
                    "usage": {"input": 10, "output": 10}
                }))])));
            }
            Ok(Box::pin(futures::stream::iter(vec![Ok(serde_json::json!({
                "type": "result",
                "stop": "stop",
                "text": "updated board",
                "usage": {"input": 10, "output": 5}
            }))])))
        }
    }

    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let ctrl = RuntimeController::new(
        ws.clone(),
        Some(home.clone()),
        cfg,
        Some(Arc::new(TaskBoardMockProtocol)),
    );
    let snap0 = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-tb-snap".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap0.session_id.clone();

    // 1. Verify project_watch_event emits a single canonical TaskBoardUpdated carrying `rev`
    //    and native TodoStatus::Blocked.
    let mut rx = ctrl.subscribe();
    {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let mut seen = std::collections::HashSet::new();
        let ev = serde_json::json!({
            "type": "task_board",
            "conversationId": "main",
            "rev": 4,
            "activeHeadline": "Check blocked item",
            "items": [
                {"id": "1", "title": "Root blocked", "status": "blocked"}
            ]
        });
        project_watch_event(
            &ev,
            &Arc::downgrade(&st),
            &Weak::new(),
            &st.session,
            &st.draft_queue,
            &st.goal,
            &st.gate,
            &st.recap_gate,
            &ctrl.event_tx.scoped(&sid),
            &mut seen,
        )
        .await;
    }
    let env = rx.try_recv().expect("expected single TaskBoardUpdated event");
    match env.event {
        RuntimeEvent::TaskBoardUpdated {
            conversation_id,
            rev,
            active_headline,
            todos,
        } => {
            assert_eq!(conversation_id, "main");
            assert_eq!(rev, Some(4));
            assert_eq!(active_headline.as_deref(), Some("Check blocked item"));
            assert_eq!(todos.len(), 1);
            assert_eq!(todos[0].status, TodoStatus::Blocked);
        }
        other => panic!("expected TaskBoardUpdated, got {other:?}"),
    }
    assert!(
        rx.try_recv().is_err(),
        "task_board watch event must not emit a duplicate TodosUpdated event"
    );

    // 2. Drive real Solaris `task_board` commits on both root and a writable child conversation,
    //    then verify `build_runtime_snapshot` carries `task_board_rev` + `todos` while
    //    `build_subagent_entry_by_id(..., false)` omits `todos` yet retains `task_board_rev`
    //    and `active_headline`.
    ctrl.submit_prompt(vec![ContentPart::text("update root board")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(std::time::Duration::from_secs(5)))
        .await
        .unwrap();

    let child_cid = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let mut opts = solaris_agent::CreateConversationOptions::new("general-purpose");
        opts.parent_id = Some("main".to_owned());
        let conv = st.session.conversations().create(opts).await.unwrap();
        let cid = conv.id().to_owned();
        conv.submit("update child board", None).await.unwrap();
        cid
    };
    ctrl.wait_until_idle(Some(std::time::Duration::from_secs(5)))
        .await
        .unwrap();
    let (entry_no_todos, snap_with_child) = {
        let st = ctrl.session_state(Some(&sid)).await.unwrap();
        let cfg_snap = ctrl.config.read().clone();
        let partial = build_subagent_entry_by_id(&st.session, &st.gate, &child_cid, false)
            .expect("child entry");
        let full_snap = build_runtime_snapshot(&st, &cfg_snap);
        (partial, full_snap)
    };
    assert_eq!(snap_with_child.task_board_rev, Some(1));
    assert_eq!(snap_with_child.todos.len(), 2);
    assert_eq!(snap_with_child.todos[1].status, TodoStatus::Blocked);

    assert!(
        entry_no_todos.todos.is_empty(),
        "include_todos=false must omit todos payload"
    );
    assert_eq!(entry_no_todos.task_board_rev, Some(1));
    assert_eq!(
        entry_no_todos.active_headline.as_deref(),
        Some("Inspect schema")
    );

    let child_snap = snap_with_child
        .subagents
        .iter()
        .find(|s| s.conversation_id == child_cid)
        .expect("snapshot must include child subagent");
    assert_eq!(child_snap.task_board_rev, Some(1));
    assert_eq!(child_snap.active_headline.as_deref(), Some("Inspect schema"));
    assert_eq!(child_snap.todos.len(), 2);
    assert_eq!(child_snap.todos[1].status, TodoStatus::Blocked);

    ctrl.shutdown().await;
}

#[tokio::test]
async fn active_goal_survives_post_compaction_continuation_against_strict_wire_servers() {
    use std::collections::HashSet;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn validate_strict_wire(backend: &str, body: &Value) -> Result<(), String> {
        let declared: HashSet<&str> = body
            .get("tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| match backend {
                "chat-completions" => t["function"]["name"].as_str(),
                _ => t["name"].as_str(),
            })
            .collect();

        match backend {
            "chat-completions" => {
                let msgs = body["messages"]
                    .as_array()
                    .ok_or("missing chat messages array")?;
                let mut saw_user = false;
                let mut first_non_system_role: Option<&str> = None;
                let mut prev_role: Option<&str> = None;
                for m in msgs {
                    let role = m["role"].as_str().unwrap_or_default();
                    if role != "system" && first_non_system_role.is_none() {
                        first_non_system_role = Some(role);
                    }
                    if role == "user" {
                        saw_user = true;
                        if prev_role == Some("user") {
                            return Err("consecutive chat user messages".into());
                        }
                        if let Some(arr) = m["content"].as_array()
                            && arr.is_empty()
                        {
                            return Err("empty chat user content array".into());
                        }
                    }
                    if role == "assistant" {
                        if m.get("reasoning_content").and_then(Value::as_str) == Some("") {
                            return Err("synthetic empty reasoning_content".into());
                        }
                        if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
                            for tc in calls {
                                let name = tc["function"]["name"].as_str().unwrap_or_default();
                                if !declared.contains(name) {
                                    return Err(format!("undeclared chat tool_call: {name}"));
                                }
                            }
                        }
                    }
                    prev_role = Some(role);
                }
                if !saw_user {
                    return Err("missing chat user message".into());
                }
                if first_non_system_role != Some("user") {
                    return Err(format!(
                        "first non-system chat message must be user, got {first_non_system_role:?}"
                    ));
                }
                Ok(())
            }
            "anthropic-messages" => {
                let msgs = body["messages"]
                    .as_array()
                    .ok_or("missing anthropic messages array")?;
                if msgs.first().and_then(|m| m["role"].as_str()) != Some("user") {
                    return Err("anthropic messages must start with role=user".into());
                }
                if body["messages"].to_string().contains("[Conversation context]") {
                    return Err("unexpected [Conversation context] shim on anthropic".into());
                }
                let mut prev_role: Option<&str> = None;
                for m in msgs {
                    let role = m["role"].as_str().unwrap_or_default();
                    if prev_role == Some(role) {
                        return Err(format!("consecutive anthropic {role} messages"));
                    }
                    if role == "assistant"
                        && let Some(arr) = m["content"].as_array()
                    {
                        for (idx, b) in arr.iter().enumerate() {
                            if idx > 0
                                && matches!(
                                    b["type"].as_str(),
                                    Some("thinking" | "redacted_thinking")
                                )
                            {
                                return Err("mid-message thinking block in anthropic assistant".into());
                            }
                            if b["type"].as_str() == Some("tool_use") {
                                let name = b["name"].as_str().unwrap_or_default();
                                if !declared.contains(name) {
                                    return Err(format!("undeclared anthropic tool_use: {name}"));
                                }
                            }
                        }
                    }
                    prev_role = Some(role);
                }
                if body.get("thinking").and_then(|t| t["type"].as_str()) == Some("enabled") {
                    let last_pure_user = msgs.iter().rposition(|m| {
                        m["role"].as_str() == Some("user")
                            && m["content"].as_array().is_some_and(|arr| {
                                !arr.is_empty()
                                    && arr.iter().all(|b| b["type"].as_str() != Some("tool_result"))
                            })
                    });
                    let tail_start = last_pure_user.map_or(0, |i| i + 1);
                    for m in &msgs[tail_start..] {
                        if m["role"].as_str() == Some("assistant") {
                            let first_ty = m["content"]
                                .as_array()
                                .and_then(|arr| arr.first())
                                .and_then(|b| b["type"].as_str());
                            if !matches!(first_ty, Some("thinking" | "redacted_thinking")) {
                                return Err("thinking enabled with unsigned tail assistant".into());
                            }
                        }
                    }
                }
                Ok(())
            }
            "openai-responses" => {
                let items = body["input"]
                    .as_array()
                    .ok_or("missing responses input array")?;
                let mut saw_user = false;
                for item in items {
                    if item["type"].as_str() == Some("message")
                        && item["role"].as_str() == Some("user")
                    {
                        saw_user = true;
                    }
                    if item["type"].as_str() == Some("function_call") {
                        let name = item["name"].as_str().unwrap_or_default();
                        if !declared.contains(name) {
                            return Err(format!("undeclared responses function_call: {name}"));
                        }
                    }
                }
                if !saw_user {
                    return Err("missing responses user input".into());
                }
                Ok(())
            }
            other => Err(format!("unknown backend {other}")),
        }
    }

    fn sse_text(backend: &str, text: &str) -> String {
        match backend {
            "chat-completions" => format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]}),
                json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 50, "completion_tokens": 10}})
            ),
            "anthropic-messages" => format!(
                concat!(
                    "event: message_start\ndata: {}\n\n",
                    "event: content_block_start\ndata: {}\n\n",
                    "event: content_block_delta\ndata: {}\n\n",
                    "event: content_block_delta\ndata: {}\n\n",
                    "event: content_block_stop\ndata: {}\n\n",
                    "event: content_block_start\ndata: {}\n\n",
                    "event: content_block_delta\ndata: {}\n\n",
                    "event: content_block_stop\ndata: {}\n\n",
                    "event: message_delta\ndata: {}\n\n",
                    "event: message_stop\ndata: {}\n\n",
                ),
                json!({"type": "message_start", "message": {"usage": {"input_tokens": 50, "output_tokens": 1}}}),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "thought"}}),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig_goal_ok"}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": text}}),
                json!({"type": "content_block_stop", "index": 1}),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 10}}),
                json!({"type": "message_stop"}),
            ),
            "openai-responses" => format!(
                "data: {}\n\ndata: {}\n\n",
                json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": text}),
                json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 50, "output_tokens": 10}}}),
            ),
            other => panic!("unsupported backend {other}"),
        }
    }

    fn sse_tool_calls(backend: &str, calls: &[(&str, &str, &str)]) -> String {
        match backend {
            "chat-completions" => {
                let mut frames = String::new();
                for (idx, (id, name, args)) in calls.iter().enumerate() {
                    frames.push_str(&format!(
                        "data: {}\n\n",
                        json!({
                            "choices": [{
                                "index": 0,
                                "delta": {
                                    "tool_calls": [{
                                        "index": idx,
                                        "id": id,
                                        "type": "function",
                                        "function": {"name": name, "arguments": args}
                                    }]
                                },
                                "finish_reason": null
                            }]
                        })
                    ));
                }
                frames.push_str(&format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}],
                        "usage": {"prompt_tokens": 50, "completion_tokens": 15}
                    })
                ));
                frames
            }
            "anthropic-messages" => {
                let mut frames = format!(
                    concat!(
                        "event: message_start\ndata: {}\n\n",
                        "event: content_block_start\ndata: {}\n\n",
                        "event: content_block_delta\ndata: {}\n\n",
                        "event: content_block_delta\ndata: {}\n\n",
                        "event: content_block_stop\ndata: {}\n\n",
                    ),
                    json!({"type": "message_start", "message": {"usage": {"input_tokens": 50, "output_tokens": 1}}}),
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "calling tools"}}),
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig_tool_ok"}}),
                    json!({"type": "content_block_stop", "index": 0}),
                );
                for (idx, (id, name, args)) in calls.iter().enumerate() {
                    let block_idx = idx + 1;
                    frames.push_str(&format!(
                        concat!(
                            "event: content_block_start\ndata: {}\n\n",
                            "event: content_block_delta\ndata: {}\n\n",
                            "event: content_block_stop\ndata: {}\n\n",
                        ),
                        json!({"type": "content_block_start", "index": block_idx, "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}),
                        json!({"type": "content_block_delta", "index": block_idx, "delta": {"type": "input_json_delta", "partial_json": args}}),
                        json!({"type": "content_block_stop", "index": block_idx}),
                    ));
                }
                frames.push_str(&format!(
                    "event: message_delta\ndata: {}\n\nevent: message_stop\ndata: {}\n\n",
                    json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 15}}),
                    json!({"type": "message_stop"}),
                ));
                frames
            }
            "openai-responses" => {
                let mut frames = String::new();
                for (idx, (id, name, args)) in calls.iter().enumerate() {
                    frames.push_str(&format!(
                        "data: {}\n\ndata: {}\n\n",
                        json!({"type": "response.output_item.added", "output_index": idx, "item": {"type": "function_call", "call_id": id, "name": name}}),
                        json!({"type": "response.output_item.done", "output_index": idx, "item": {"type": "function_call", "call_id": id, "name": name, "arguments": args}}),
                    ));
                }
                frames.push_str(&format!(
                    "data: {}\n\n",
                    json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 50, "output_tokens": 15}}})
                ));
                frames
            }
            other => panic!("unsupported backend {other}"),
        }
    }

    fn sse_invalid_request(backend: &str) -> String {
        if backend == "anthropic-messages" {
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"invalid_request\",\"message\":\"rejected\"}}\n\n"
                .to_owned()
        } else {
            "data: {\"error\":{\"type\":\"invalid_request\",\"message\":\"rejected\"}}\n\n"
                .to_owned()
        }
    }

    fn collect_all_strings(val: &Value, out: &mut String) {
        match val {
            Value::String(s) => {
                out.push_str(s);
                out.push('\n');
            }
            Value::Array(arr) => {
                for v in arr {
                    collect_all_strings(v, out);
                }
            }
            Value::Object(map) => {
                for v in map.values() {
                    collect_all_strings(v, out);
                }
            }
            _ => {}
        }
    }

    for (backend, api_backend) in [
        ("chat-completions", "chat_completions"),
        ("anthropic-messages", "anthropic"),
        ("openai-responses", "responses"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop_server);
        let rejected_reasons: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let rej_c = Arc::clone(&rejected_reasons);
        let saw_compaction_req = Arc::new(AtomicUsize::new(0));
        let sc_c = Arc::clone(&saw_compaction_req);
        let saw_post_compact_board_notice = Arc::new(AtomicUsize::new(0));
        let spc_c = Arc::clone(&saw_post_compact_board_notice);
        let saw_anthropic_thinking_post_compact = Arc::new(AtomicUsize::new(0));
        let sat_c = Arc::clone(&saw_anthropic_thinking_post_compact);
        let main_step = Arc::new(AtomicUsize::new(0));
        let ms_c = Arc::clone(&main_step);
        let backend_owned = backend.to_owned();

        let srv_thread = std::thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    continue;
                }
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err()
                        || line == "\r\n"
                        || line.is_empty()
                    {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                let _ = reader.read_exact(&mut body_bytes);
                let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
                let mut plain_text = String::new();
                collect_all_strings(&body, &mut plain_text);

                let sse = if let Err(reason) = validate_strict_wire(&backend_owned, &body) {
                    rej_c.lock().unwrap().push(reason);
                    sse_invalid_request(&backend_owned)
                } else if plain_text.contains("generating the session title") {
                    sse_text(&backend_owned, r#"{"session_title":"Post-compaction goal"}"#)
                } else if plain_text.contains("<context_units>") {
                    sc_c.fetch_add(1, Ordering::SeqCst);
                    let mut unit_ids: Vec<String> = Vec::new();
                    for tok in plain_text.split_whitespace() {
                        let clean = tok
                            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                        if clean.starts_with("u_")
                            && !clean[2..].is_empty()
                            && clean[2..].chars().all(|c| c.is_ascii_digit())
                            && !unit_ids.iter().any(|u| u == clean)
                        {
                            unit_ids.push(clean.to_owned());
                        }
                    }
                    let start_u = unit_ids
                        .first()
                        .cloned()
                        .unwrap_or_else(|| "u_1".to_owned());
                    let end_u = unit_ids
                        .last()
                        .cloned()
                        .unwrap_or_else(|| start_u.clone());
                    let plan = json!({
                        "spans": [{
                            "action": "compact",
                            "startUnitId": start_u,
                            "endUnitId": end_u,
                            "summary": "Earlier progress summarized cleanly.",
                            "preservedRefs": []
                        }]
                    })
                    .to_string();
                    sse_text(&backend_owned, &plan)
                } else if plain_text.contains("Goal completion auditor")
                    || plain_text.contains("missing_evidence")
                {
                    sse_text(
                        &backend_owned,
                        r#"{"verified":true,"missing_evidence":""}"#,
                    )
                } else {
                    let step = ms_c.fetch_add(1, Ordering::SeqCst);
                    match step {
                        // Turn 1 Step 1: seed task_board (`lastUpdatedMsgIndex >= 0`) so post-compaction
                        // step genuinely emits `task_board_notice(reason="compacted")`!
                        0 => {
                            let tb_args = json!({
                                "action": "update",
                                "items": [{
                                    "id": "t1",
                                    "title": "Verify post-compaction Goal",
                                    "status": "pending"
                                }]
                            })
                            .to_string();
                            sse_tool_calls(
                                &backend_owned,
                                &[("call_tb_seed", "task_board", &tb_args)],
                            )
                        }
                        // Turn 1 Step 2: finish Turn 1 cleanly in Normal mode (zero background races).
                        1 => sse_text(&backend_owned, "Task board seeded."),
                        // Post-compaction Goal Step 1 (woken via `/goal set` `post_to_inbox`, ZERO raw user msgs!):
                        // verify compacted anchor + `task_board_notice(reason="compacted")`, then complete task + Goal.
                        2 => {
                            if plain_text.contains("Earlier progress summarized cleanly.")
                                && plain_text.contains("<task_board rev=\"1\"")
                                && plain_text.contains("Verify post-compaction Goal")
                            {
                                spc_c.fetch_add(1, Ordering::SeqCst);
                            }
                            if backend_owned == "anthropic-messages"
                                && body.get("thinking").and_then(|t| t["type"].as_str())
                                    == Some("enabled")
                            {
                                sat_c.fetch_add(1, Ordering::SeqCst);
                            }
                            let tb_done = json!({
                                "action": "update",
                                "items": [{
                                    "id": "t1",
                                    "title": "Verify post-compaction Goal",
                                    "status": "done"
                                }]
                            })
                            .to_string();
                            let goal_done = json!({
                                "status": "complete",
                                "completion_report": "Post-compaction work and verification complete."
                            })
                            .to_string();
                            sse_tool_calls(
                                &backend_owned,
                                &[
                                    ("call_tb_done", "task_board", &tb_done),
                                    ("call_goal_done", "update_goal", &goal_done),
                                ],
                            )
                        }
                        // Post-compaction Goal Step 2: final reply triggering real Goal completion auditor critic.
                        _ => sse_text(&backend_owned, "Post-compaction goal completed."),
                    }
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("grow-home");
        let ws = dir.path().join("workspace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                r#"
[models]
default = "prov/m1"

[goal]
verify_completion = true

[provider.prov]
api_backend = "{api_backend}"

[provider.prov.options]
base_url = "http://{addr}/v1"
api_key = "sk-test"

[provider.prov.models."m1"]
model = "m1"
context_window = 200000
max_output_tokens = 16000
reasoning_efforts = ["low", "medium", "high"]
"#
            ),
        )
        .unwrap();

        let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
        let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, None);
        let mut rx = ctrl.subscribe();
        let sid = format!("sess-post-compact-{backend}");
        ctrl.new_session(NewSessionParams {
            session_id: Some(sid.clone()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            behavior: Some(BehaviorId::Normal),
            ..Default::default()
        })
        .await
        .unwrap();
        ctrl.switch_model("prov/m1", Some(ReasoningEffort::High))
            .await
            .unwrap();

        // 1. Run Turn 1 in Normal mode to seed a real `task_board` item + compressible history.
        ctrl.submit_prompt(
            vec![ContentPart::text(format!(
                "Prepare large task context {}",
                "X".repeat(1_200)
            ))],
            false,
        )
        .await
        .unwrap();
        let turn1_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut turn1_done = false;
        while tokio::time::Instant::now() < turn1_deadline {
            let rem = turn1_deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, rx.recv()).await {
                Ok(Ok(env)) => match env.event {
                    RuntimeEvent::TurnFailed { code, message, .. } => {
                        panic!("Turn 1 failed on {backend}: [{code}] {message}");
                    }
                    RuntimeEvent::TurnCompleted { .. } => {
                        turn1_done = true;
                        break;
                    }
                    _ => {}
                },
                _ => break,
            }
        }
        assert!(turn1_done, "Turn 1 must complete cleanly on {backend}");

        // 2. Compact all Turn 1 units while idle (`u_1..u_N` -> ZERO raw `user` messages remain).
        ctrl.compact_session(None).await.unwrap();
        let comp_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut comp_done = false;
        while tokio::time::Instant::now() < comp_deadline {
            let rem = comp_deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, rx.recv()).await {
                Ok(Ok(env)) => match env.event {
                    RuntimeEvent::CompactionSettled { compacted, .. } => {
                        assert!(
                            compacted,
                            "CompactionSettled must report compacted=true on {backend}"
                        );
                        comp_done = true;
                        break;
                    }
                    _ => {}
                },
                _ => break,
            }
        }
        assert!(comp_done, "CompactionCompleted must fire on {backend}");
        assert_eq!(
            saw_compaction_req.load(Ordering::SeqCst),
            1,
            "compaction sideband must run once on {backend}"
        );

        // 3. Start Goal via `/goal set` (`post_to_inbox("goal", "[Goal Started]...")` with ZERO new user msg!).
        //    Post-compaction turn must carry `compacted_context_anchor` + `task_board_notice(reason="compacted")`,
        //    pass strict wire validation, run the real Goal critic, and settle to `GoalStatus::Completed`.
        ctrl.execute_goal_slash_for(None, "set Finish post-compaction objective")
            .await
            .unwrap();

        let goal_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut post_compact_turn_completed = false;
        let mut goal_completed_event = false;
        while tokio::time::Instant::now() < goal_deadline
            && !(post_compact_turn_completed && goal_completed_event)
        {
            let rem = goal_deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(rem, rx.recv()).await {
                Ok(Ok(env)) => match env.event {
                    RuntimeEvent::TurnFailed { code, message, .. } => {
                        panic!(
                            "post-compaction Goal turn failed on {backend}: [{code}] {message}"
                        );
                    }
                    RuntimeEvent::TurnCompleted { .. } => {
                        post_compact_turn_completed = true;
                    }
                    RuntimeEvent::GoalUpdated(Some(g))
                        if g.status == GoalStatus::Completed =>
                    {
                        goal_completed_event = true;
                    }
                    _ => {}
                },
                _ => break,
            }
        }

        assert!(
            rejected_reasons.lock().unwrap().is_empty(),
            "strict wire validator rejected request on {backend}: {:?}",
            rejected_reasons.lock().unwrap()
        );
        assert!(
            post_compact_turn_completed,
            "post-compaction Goal turn must emit TurnCompleted on {backend}"
        );
        assert!(
            goal_completed_event,
            "post-compaction Goal must settle to GoalStatus::Completed on {backend}"
        );
        assert_eq!(
            saw_post_compact_board_notice.load(Ordering::SeqCst),
            1,
            "post-compaction Goal step must carry compacted anchor AND task_board_notice(reason=compacted) on {backend}"
        );
        if backend == "anthropic-messages" {
            assert_eq!(
                saw_anthropic_thinking_post_compact.load(Ordering::SeqCst),
                1,
                "Anthropic Extended Thinking must stay enabled after compaction"
            );
        }
        let snap = ctrl.snapshot().await.unwrap();
        assert_eq!(
            snap.goal.as_ref().map(|g| g.status),
            Some(GoalStatus::Completed),
            "authoritative snapshot Goal status must be Completed on {backend}"
        );

        ctrl.shutdown().await;
        stop_server.store(true, Ordering::SeqCst);
        let _ = srv_thread.join();
    }
}

#[tokio::test]
async fn live_runtime_target_closed_hint_and_conversation_terminate_slot_reclamation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use solaris_agent::{ModelStream, Protocol};

    struct MockTerminateProtocol {
        main_step: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Protocol for MockTerminateProtocol {
        async fn stream(&self, req: Value) -> solaris_agent::Result<ModelStream> {
            let msgs = req["payload"]["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let last_msg = msgs
                .last()
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str);
            if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                let text = r#"{"session_title":"Target closed test"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": text})),
                    Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": {"input": 0, "output": 0}
                    })),
                ])));
            }
            let sys = msgs
                .first()
                .and_then(|m| m["content"].as_str())
                .unwrap_or("");
            let is_main = sys.contains("<conversation_coordination>");
            let events = if !is_main {
                vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": "child finished"})),
                    Ok(json!({
                        "type": "result",
                        "text": "child finished",
                        "stop": "stop",
                        "usage": {"input": 20, "output": 10}
                    })),
                ]
            } else {
                let step = self.main_step.fetch_add(1, Ordering::SeqCst);
                let tool_res = |id: &str, name: &str, args: &str| {
                    vec![Ok(json!({
                        "type": "result",
                        "text": "",
                        "toolCalls": [{"id": id, "name": name, "arguments": args}],
                        "stop": "tools",
                        "usage": {"input": 20, "output": 10}
                    }))]
                };
                match step {
                    0 => tool_res(
                        "sp_e",
                        "conversation_spawn",
                        "{\"profileId\":\"explore\",\"conversationId\":\"c_exp\",\"prompt\":\"inspect\"}",
                    ),
                    1 => tool_res(
                        "obs_e",
                        "conversation_observe",
                        "{\"conversationIds\":[\"c_exp\"],\"wait\":true,\"timeoutMs\":3000}",
                    ),
                    2 => tool_res(
                        "send_closed_e",
                        "conversation_send",
                        "{\"targetId\":\"c_exp\",\"content\":\"follow up\"}",
                    ),
                    3 => tool_res(
                        "sp_c",
                        "conversation_spawn",
                        "{\"profileId\":\"coder\",\"conversationId\":\"c_cod\",\"prompt\":\"edit\"}",
                    ),
                    4 => tool_res(
                        "obs_c",
                        "conversation_observe",
                        "{\"conversationIds\":[\"c_cod\"],\"wait\":true,\"timeoutMs\":3000}",
                    ),
                    5 => tool_res(
                        "terminate_c",
                        "conversation_terminate",
                        "{\"targetId\":\"c_cod\"}",
                    ),
                    _ => vec![
                        Ok(json!({"type": "delta", "kind": "text", "text": "all done"})),
                        Ok(json!({
                            "type": "result",
                            "text": "all done",
                            "stop": "stop",
                            "usage": {"input": 20, "output": 10}
                        })),
                    ],
                }
            };
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
[models]
default = "mock/m-1"

[provider.mock]
api_backend = "chat_completions"

[provider.mock.options]
api_key = "test-key"
base_url = "http://127.0.0.1:9/v1"

[provider.mock.models."m-1"]
model = "m-1"
context_window = 128000
max_output_tokens = 4096
"#,
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let proto: Arc<dyn Protocol> = Arc::new(MockTerminateProtocol {
        main_step: AtomicUsize::new(0),
    });
    let ctrl = RuntimeController::new(ws, Some(home), cfg, Some(proto));
    let mut rx = ctrl.subscribe();
    ctrl.new_session(NewSessionParams {
        permission_mode: Some(PermissionMode::AlwaysApprove),
        behavior: Some(BehaviorId::Normal),
        ..Default::default()
    })
    .await
    .unwrap();

    // Root profile mounts `conversation_terminate`, `conversation_configure`, and `conversation_delegate`.
    let root_tools: Vec<String> = {
        let st = ctrl.require_active().await.unwrap();
        st.session
            .list_tools(Some("main"), None)
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect()
    };
    assert!(
        root_tools.iter().any(|t| t == "conversation_terminate"),
        "root Grow profile must mount conversation_terminate"
    );
    assert!(
        root_tools.iter().any(|t| t == "conversation_configure"),
        "root Grow profile must mount conversation_configure"
    );
    assert!(
        root_tools.iter().any(|t| t == "conversation_delegate"),
        "root Grow profile must mount conversation_delegate"
    );

    ctrl.submit_prompt(
        vec![ContentPart::text("exercise target-closed and terminate")],
        false,
    )
    .await
    .unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut main_completed = false;
    let mut send_closed_error: Option<String> = None;
    let mut saw_coder_closed = false;
    while tokio::time::Instant::now() < deadline && !main_completed {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, rx.recv()).await {
            Ok(Ok(env)) => match env.event {
                RuntimeEvent::ToolCallState {
                    conversation_id,
                    tool_name,
                    status: ToolCallLifecycle::Failed,
                    output_text,
                    is_error: true,
                    ..
                } if conversation_id == "main" && tool_name == "conversation_send" => {
                    send_closed_error = output_text;
                }
                RuntimeEvent::SubagentUpdated(entry)
                    if entry.conversation_id == "c_cod" && entry.lifecycle == "closed" =>
                {
                    saw_coder_closed = true;
                }
                RuntimeEvent::TurnCompleted { conversation_id, .. }
                    if conversation_id == "main" =>
                {
                    main_completed = true;
                }
                RuntimeEvent::TurnFailed {
                    conversation_id,
                    code,
                    message,
                    ..
                } if conversation_id == "main" => {
                    panic!("main turn failed unexpectedly: [{code}] {message}");
                }
                _ => {}
            },
            _ => break,
        }
    }

    assert!(main_completed, "main turn must complete cleanly");
    let err_msg = send_closed_error
        .expect("RuntimeEvent::ToolCallState must surface failed conversation_send error");
    assert!(
        err_msg.contains("ephemeral") && err_msg.contains("conversation_ask"),
        "Watch projection must surface structured target-closed hint, got: {err_msg}"
    );
    assert!(
        saw_coder_closed,
        "conversation_terminate must transition persistent coder child to lifecycle=closed"
    );

    // Leaf profiles (`explore` and `coder`) must NOT mount `conversation_terminate`,
    // `conversation_configure`, or `conversation_delegate`.
    let st = ctrl.require_active().await.unwrap();
    for leaf_cid in ["c_exp", "c_cod"] {
        let leaf_tools: Vec<String> = st
            .session
            .list_tools(Some(leaf_cid), None)
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        for forbidden in [
            "conversation_terminate",
            "conversation_configure",
            "conversation_delegate",
        ] {
            assert!(
                !leaf_tools.iter().any(|t| t == forbidden),
                "leaf profile conversation '{leaf_cid}' must NOT mount {forbidden}"
            );
        }
        assert_eq!(
            st.session
                .conversation(leaf_cid)
                .unwrap()
                .record()
                .unwrap()["lifecycle"],
            json!("closed")
        );
    }

    ctrl.shutdown().await;
}

#[tokio::test]
async fn live_runtime_subagent_spawn_inheritance_overrides_and_midflight_configure() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use solaris_agent::{ModelStream, Protocol};

    struct MockSubagentControlProtocol {
        main_step: AtomicUsize,
        cfg_child_step: AtomicUsize,
        cfg_child_in_step0: Arc<tokio::sync::Notify>,
        cfg_child_release_step0: Arc<tokio::sync::Notify>,
        main_sys_prompt: parking_lot::Mutex<Option<String>>,
        child_wire_calls: parking_lot::Mutex<Vec<(String, String, Option<String>)>>,
    }

    #[async_trait::async_trait]
    impl Protocol for MockSubagentControlProtocol {
        async fn stream(&self, req: Value) -> solaris_agent::Result<ModelStream> {
            let msgs = req["payload"]["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let last_msg = msgs
                .last()
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str);
            if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                let text = r#"{"session_title":"Subagent model control test"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": text})),
                    Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": {"input": 0, "output": 0}
                    })),
                ])));
            }
            if last_msg.is_some_and(|s| s.contains("<delegated_task>")) {
                let text = r#"{"child_title":"Scripted child"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": text})),
                    Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": {"input": 0, "output": 0}
                    })),
                ])));
            }
            let sys = msgs
                .first()
                .and_then(|m| m["content"].as_str())
                .unwrap_or("");
            let is_main = sys.contains("<conversation_coordination>");
            let wire_model = req["payload"]["model"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let wire_effort = req["payload"]
                .get("reasoningEffort")
                .and_then(Value::as_str)
                .map(str::to_owned);

            if !is_main {
                let first_user = msgs
                    .iter()
                    .find(|m| m["role"].as_str() == Some("user"))
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                self.child_wire_calls.lock().push((
                    first_user.clone(),
                    wire_model,
                    wire_effort,
                ));
                if first_user == "cfg_active_prompt" {
                    let cstep = self.cfg_child_step.fetch_add(1, Ordering::SeqCst);
                    if cstep == 0 {
                        self.cfg_child_in_step0.notify_one();
                        self.cfg_child_release_step0.notified().await;
                        // Execute one fast tool call so Solaris crosses a safe step boundary
                        // and drains the queued `conversation_configure` before step 1!
                        return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                            "type": "result",
                            "text": "",
                            "toolCalls": [{
                                "id": "cfg_child_ls",
                                "name": "list_dir",
                                "arguments": "{\"target_directory\":\".\"}"
                            }],
                            "stop": "tools",
                            "usage": {"input": 10, "output": 5}
                        }))])));
                    }
                }
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": "child ok"})),
                    Ok(json!({
                        "type": "result",
                        "text": "child ok",
                        "stop": "stop",
                        "usage": {"input": 10, "output": 5}
                    })),
                ])));
            }

            {
                let mut slot = self.main_sys_prompt.lock();
                if slot.is_none() {
                    *slot = Some(sys.to_owned());
                }
            }
            let step = self.main_step.fetch_add(1, Ordering::SeqCst);
            let tool_res = |id: &str, name: &str, args: &str| {
                vec![Ok(json!({
                    "type": "result",
                    "text": "",
                    "toolCalls": [{"id": id, "name": name, "arguments": args}],
                    "stop": "tools",
                    "usage": {"input": 20, "output": 10}
                }))]
            };
            let events = match step {
                // 0. Spawn without model/effort -> inherits live parent (`mock/m-pro`, `max`).
                0 => tool_res(
                    "sp_inherit",
                    "conversation_spawn",
                    "{\"profileId\":\"coder\",\"conversationId\":\"c_inherit\",\"prompt\":\"inherit_prompt\"}",
                ),
                // 1. Explicit model + effort override (`mock/m-default`, `low`).
                1 => tool_res(
                    "sp_override",
                    "conversation_spawn",
                    "{\"profileId\":\"explore\",\"conversationId\":\"c_override\",\"model\":\"mock/m-default\",\"effort\":\"low\",\"prompt\":\"override_prompt\"}",
                ),
                // 2. Explicit model + effort: null (clears effort).
                2 => tool_res(
                    "sp_clear",
                    "conversation_spawn",
                    "{\"profileId\":\"explore\",\"conversationId\":\"c_clear\",\"model\":\"mock/m-default\",\"effort\":null,\"prompt\":\"clear_prompt\"}",
                ),
                // 3. Invalid effort on explicit non-reasoning model (Phase 1 preflight).
                3 => tool_res(
                    "sp_bad",
                    "conversation_spawn",
                    "{\"profileId\":\"explore\",\"conversationId\":\"c_bad\",\"model\":\"mock/m-lite\",\"effort\":\"high\",\"prompt\":\"bad_prompt\"}",
                ),
                // 4. Omit `model` with `effort: "low"` on worktree-isolated `coder`:
                //    Solaris Phase 1 passes against profile default (`mock/m-default` supports `low`),
                //    then `build_spawn_resolver` redirects to `parent_model` (`mock/m-pro` only supports
                //    `medium`/`max`) and fails fast BEFORE creating any worktree!
                4 => tool_res(
                    "sp_bad_redirect",
                    "conversation_spawn",
                    "{\"profileId\":\"coder\",\"conversationId\":\"c_bad_redirect\",\"effort\":\"low\",\"prompt\":\"bad_redirect_prompt\"}",
                ),
                // 5. Spawn persistent coder on `mock/m-default` + `low`, pausing inside step 0.
                5 => tool_res(
                    "sp_cfg",
                    "conversation_spawn",
                    "{\"profileId\":\"coder\",\"conversationId\":\"c_cfg\",\"model\":\"mock/m-default\",\"effort\":\"low\",\"prompt\":\"cfg_active_prompt\"}",
                ),
                // 6. Wait until `c_cfg` is genuinely active mid-turn, then queue `conversation_configure`!
                6 => {
                    self.cfg_child_in_step0.notified().await;
                    tool_res(
                        "cfg_queued",
                        "conversation_configure",
                        "{\"targetId\":\"c_cfg\",\"model\":\"mock/m-pro\",\"effort\":\"max\"}",
                    )
                }
                // 7. Release `c_cfg` so it crosses step boundary onto `mock/m-pro` + `max`,
                //    and wait specifically on `c_cfg` until it settles to `idle`.
                7 => {
                    self.cfg_child_release_step0.notify_one();
                    tool_res(
                        "obs_cfg",
                        "conversation_observe",
                        "{\"conversationIds\":[\"c_cfg\"],\"wait\":true,\"timeoutMs\":5000}",
                    )
                }
                // 8. While `c_cfg` is now idle, apply immediate `conversation_configure` clearing effort.
                8 => tool_res(
                    "cfg_immediate",
                    "conversation_configure",
                    "{\"targetId\":\"c_cfg\",\"model\":\"mock/m-lite\",\"effort\":null}",
                ),
                _ => vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": "control flow complete"})),
                    Ok(json!({
                        "type": "result",
                        "text": "control flow complete",
                        "stop": "stop",
                        "usage": {"input": 20, "output": 10}
                    })),
                ],
            };
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
[models]
default = "mock/m-default"

[provider.mock]
api_backend = "chat_completions"

[provider.mock.options]
api_key = "test-key"
base_url = "http://127.0.0.1:9/v1"

[provider.mock.models."m-default"]
model = "m-default"
context_window = 128000
max_output_tokens = 4096
reasoning_efforts = ["low", "high"]

[provider.mock.models."m-pro"]
model = "m-pro"
context_window = 256000
max_output_tokens = 8192
reasoning_efforts = ["medium", "max"]

[provider.mock.models."m-lite"]
model = "m-lite"
context_window = 64000
max_output_tokens = 4096
reasoning_efforts = []
"#,
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let proto = Arc::new(MockSubagentControlProtocol {
        main_step: AtomicUsize::new(0),
        cfg_child_step: AtomicUsize::new(0),
        cfg_child_in_step0: Arc::new(tokio::sync::Notify::new()),
        cfg_child_release_step0: Arc::new(tokio::sync::Notify::new()),
        main_sys_prompt: parking_lot::Mutex::new(None),
        child_wire_calls: parking_lot::Mutex::new(Vec::new()),
    });
    let proto_ref = Arc::clone(&proto);
    let ctrl = RuntimeController::new(ws, Some(home), cfg, Some(proto));
    let mut rx = ctrl.subscribe();
    ctrl.new_session(NewSessionParams {
        permission_mode: Some(PermissionMode::AlwaysApprove),
        behavior: Some(BehaviorId::Normal),
        ..Default::default()
    })
    .await
    .unwrap();

    // Switch main to `mock/m-pro` + `ReasoningEffort::Max` before submitting prompt.
    ctrl.switch_model("mock/m-pro", Some(ReasoningEffort::Max))
        .await
        .unwrap();

    ctrl.submit_prompt(
        vec![ContentPart::text("exercise subagent model and effort control")],
        false,
    )
    .await
    .unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut main_completed = false;
    let mut bad_effort_err: Option<String> = None;
    let mut bad_redirect_err: Option<String> = None;
    let mut queued_cfg_out: Option<Value> = None;
    let mut immediate_cfg_out: Option<Value> = None;
    let mut subagent_updates: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    while tokio::time::Instant::now() < deadline && !main_completed {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, rx.recv()).await {
            Ok(Ok(env)) => match env.event {
                RuntimeEvent::ToolCallState {
                    conversation_id,
                    call_id,
                    status: ToolCallLifecycle::Failed,
                    output_text,
                    ..
                } if conversation_id == "main" && call_id == "sp_bad" => {
                    bad_effort_err = output_text;
                }
                RuntimeEvent::ToolCallState {
                    conversation_id,
                    call_id,
                    status: ToolCallLifecycle::Failed,
                    output_text,
                    ..
                } if conversation_id == "main" && call_id == "sp_bad_redirect" => {
                    bad_redirect_err = output_text;
                }
                RuntimeEvent::ToolCallState {
                    conversation_id,
                    call_id,
                    status: ToolCallLifecycle::Completed,
                    raw_output,
                    ..
                } if conversation_id == "main" && call_id == "cfg_queued" => {
                    queued_cfg_out = raw_output;
                }
                RuntimeEvent::ToolCallState {
                    conversation_id,
                    call_id,
                    status: ToolCallLifecycle::Completed,
                    raw_output,
                    ..
                } if conversation_id == "main" && call_id == "cfg_immediate" => {
                    immediate_cfg_out = raw_output;
                }
                RuntimeEvent::SubagentUpdated(entry) => {
                    subagent_updates.push((
                        entry.conversation_id,
                        entry.model,
                        entry.effort,
                    ));
                }
                RuntimeEvent::TurnCompleted { conversation_id, .. }
                    if conversation_id == "main" =>
                {
                    main_completed = true;
                }
                RuntimeEvent::TurnFailed {
                    conversation_id,
                    code,
                    message,
                    ..
                } if conversation_id == "main" => {
                    panic!("main turn failed unexpectedly: [{code}] {message}");
                }
                _ => {}
            },
            _ => break,
        }
    }

    assert!(main_completed, "main turn must complete cleanly");

    // 1. Verify primary system prompt discloses configured models & reasoning efforts.
    let sys_prompt = proto_ref
        .main_sys_prompt
        .lock()
        .clone()
        .expect("main system prompt must be captured");
    assert!(sys_prompt.contains("## Available Models & Reasoning Efforts"));
    assert!(sys_prompt.contains("`mock/m-default`"));
    assert!(sys_prompt.contains("`mock/m-pro` (efforts: medium, max)"));
    assert!(sys_prompt.contains("`mock/m-lite` (no reasoning effort)"));

    // 2. Verify wire calls across inheritance, explicit override, explicit null clear, and safe-boundary switch.
    let wire_calls = proto_ref.child_wire_calls.lock().clone();
    assert!(
        wire_calls.contains(&(
            "inherit_prompt".to_owned(),
            "m-pro".to_owned(),
            Some("max".to_owned()),
        )),
        "child omitting model/effort must inherit parent's live (m-pro, max), got {wire_calls:?}"
    );
    assert!(
        wire_calls.contains(&(
            "override_prompt".to_owned(),
            "m-default".to_owned(),
            Some("low".to_owned()),
        )),
        "child with explicit model/effort must use (m-default, low), got {wire_calls:?}"
    );
    assert!(
        wire_calls.contains(&(
            "clear_prompt".to_owned(),
            "m-default".to_owned(),
            None,
        )),
        "child with effort=null must omit reasoningEffort on wire, got {wire_calls:?}"
    );
    let cfg_calls: Vec<(String, Option<String>)> = wire_calls
        .iter()
        .filter(|(p, _, _)| p == "cfg_active_prompt")
        .map(|(_, m, e)| (m.clone(), e.clone()))
        .collect();
    assert_eq!(
        cfg_calls,
        vec![
            ("m-default".to_owned(), Some("low".to_owned())),
            ("m-pro".to_owned(), Some("max".to_owned())),
        ],
        "queued conversation_configure must switch active child at safe step boundary"
    );

    // 3. Verify fast-fail `effort-not-allowed` (both Phase 1 and `build_spawn_resolver`
    //    pre-worktree redirect validation), `applied: "queued"`, and `applied: "immediate"`.
    let err_str = bad_effort_err.expect("sp_bad must fail with effort-not-allowed");
    assert!(
        err_str.contains("effort-not-allowed"),
        "expected effort-not-allowed error, got: {err_str}"
    );
    let redirect_err = bad_redirect_err
        .expect("sp_bad_redirect must hit build_spawn_resolver pre-worktree effort validation");
    assert!(
        redirect_err.contains("effort-not-allowed") && redirect_err.contains("mock/m-pro"),
        "expected resolver effort-not-allowed against redirected mock/m-pro, got: {redirect_err}"
    );
    assert_eq!(
        queued_cfg_out
            .as_ref()
            .and_then(|v| v.get("applied"))
            .and_then(Value::as_str),
        Some("queued"),
        "active child configure must report applied=queued, got: {queued_cfg_out:?}"
    );
    assert_eq!(
        immediate_cfg_out
            .as_ref()
            .and_then(|v| v.get("applied"))
            .and_then(Value::as_str),
        Some("immediate"),
        "idle child configure must report applied=immediate, got: {immediate_cfg_out:?}"
    );

    // 4. Verify WatchStream emitted SubagentUpdated with updated (model, effort) including clear to None.
    assert!(
        subagent_updates.iter().any(|(cid, m, e)| {
            cid == "c_cfg" && m.as_deref() == Some("mock/m-pro") && e.as_deref() == Some("max")
        }),
        "WatchStream must emit SubagentUpdated when boundary configure takes effect: {subagent_updates:?}"
    );
    assert!(
        subagent_updates.iter().any(|(cid, m, e)| {
            cid == "c_cfg" && m.as_deref() == Some("mock/m-lite") && e.is_none()
        }),
        "WatchStream must emit SubagentUpdated when immediate configure clears effort to None: {subagent_updates:?}"
    );

    // 5. Verify final persisted record on `c_cfg` and absence of `c_bad_redirect`.
    let st = ctrl.require_active().await.unwrap();
    assert!(
        st.session.conversation("c_bad_redirect").is_err(),
        "rejected pre-worktree spawn must not create child conversation"
    );
    let rec = st.session.conversation("c_cfg").unwrap().record().unwrap();
    assert_eq!(rec.pointer("/activeBinding/model"), Some(&json!("mock/m-lite")));
    assert!(
        rec.pointer("/activeBinding/effort")
            .is_none_or(Value::is_null),
        "c_cfg effort must be cleared, got: {:?}",
        rec.pointer("/activeBinding/effort")
    );

    ctrl.shutdown().await;
}

#[tokio::test]
async fn live_runtime_idle_spawn_and_conversation_delegate_projects_delegation_assigned_prompt() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use solaris_agent::{ModelStream, Protocol};

    struct MockDelegateProtocol {
        main_step: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Protocol for MockDelegateProtocol {
        async fn stream(&self, req: Value) -> solaris_agent::Result<ModelStream> {
            let msgs = req["payload"]["messages"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let last_msg = msgs
                .last()
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str);
            if last_msg.is_some_and(|s| s.contains("generating the session title")) {
                let text = r#"{"session_title":"Delegation projection test"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": text})),
                    Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": {"input": 0, "output": 0}
                    })),
                ])));
            }
            if last_msg.is_some_and(|s| s.contains("<delegated_task>")) {
                let text = r#"{"child_title":"Delegated child"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": text})),
                    Ok(json!({
                        "type": "result",
                        "text": text,
                        "stop": "stop",
                        "usage": {"input": 0, "output": 0}
                    })),
                ])));
            }
            let sys = msgs
                .first()
                .and_then(|m| m["content"].as_str())
                .unwrap_or("");
            let is_main = sys.contains("<conversation_coordination>");
            if !is_main {
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": "Delegated analysis complete."})),
                    Ok(json!({
                        "type": "result",
                        "text": "Delegated analysis complete.",
                        "stop": "stop",
                        "usage": {"input": 15, "output": 10}
                    })),
                ])));
            }
            let step = self.main_step.fetch_add(1, Ordering::SeqCst);
            let tool_res = |id: &str, name: &str, args: &str| {
                vec![Ok(json!({
                    "type": "result",
                    "text": "",
                    "toolCalls": [{"id": id, "name": name, "arguments": args}],
                    "stop": "tools",
                    "usage": {"input": 20, "output": 10}
                }))]
            };
            let events = match step {
                // 0. Spawn idle child WITHOUT `prompt`.
                0 => tool_res(
                    "sp_idle",
                    "conversation_spawn",
                    "{\"profileId\":\"coder\",\"conversationId\":\"c_idle\"}",
                ),
                // 1. Formally delegate tracked work via `conversation_delegate`.
                1 => tool_res(
                    "del_1",
                    "conversation_delegate",
                    "{\"targetId\":\"c_idle\",\"prompt\":\"Investigate schema v7 delegation\"}",
                ),
                // 2. Observe child completion.
                2 => tool_res(
                    "obs_1",
                    "conversation_observe",
                    "{\"conversationIds\":[\"c_idle\"],\"wait\":true,\"timeoutMs\":5000}",
                ),
                _ => vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": "Delegation verified."})),
                    Ok(json!({
                        "type": "result",
                        "text": "Delegation verified.",
                        "stop": "stop",
                        "usage": {"input": 20, "output": 10}
                    })),
                ],
            };
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
[models]
default = "mock/m-1"

[provider.mock]
api_backend = "chat_completions"

[provider.mock.options]
api_key = "test-key"
base_url = "http://127.0.0.1:9/v1"

[provider.mock.models."m-1"]
model = "m-1"
context_window = 128000
max_output_tokens = 4096
"#,
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let proto: Arc<dyn Protocol> = Arc::new(MockDelegateProtocol {
        main_step: AtomicUsize::new(0),
    });
    let ctrl = RuntimeController::new(ws, Some(home), cfg, Some(proto));
    let mut rx = ctrl.subscribe();
    let snap = ctrl
        .new_session(NewSessionParams {
            permission_mode: Some(PermissionMode::AlwaysApprove),
            behavior: Some(BehaviorId::Normal),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    ctrl.submit_prompt(vec![ContentPart::text("delegate to idle worker")], false)
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut main_completed = false;
    while tokio::time::Instant::now() < deadline && !main_completed {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, rx.recv()).await {
            Ok(Ok(env)) => match env.event {
                RuntimeEvent::TurnCompleted { conversation_id, .. }
                    if conversation_id == "main" =>
                {
                    main_completed = true;
                }
                RuntimeEvent::TurnFailed {
                    conversation_id,
                    code,
                    message,
                    ..
                } if conversation_id == "main" => {
                    panic!("main turn failed unexpectedly: [{code}] {message}");
                }
                _ => {}
            },
            _ => break,
        }
    }
    assert!(main_completed, "main turn must complete cleanly");

    // 1. Child initial prompt & SubagentEntry description extract `delegation_assigned` prompt.
    let st = ctrl.require_active().await.unwrap();
    assert_eq!(
        read_conversation_initial_user_prompt(&st.session, "c_idle").as_deref(),
        Some("Investigate schema v7 delegation")
    );

    // 2. Paginated history projects child `delegation_assigned` as `role == "user"` and
    //    never leaks raw `role == "event"` records on either child or main!
    let child_page = ctrl
        .read_messages_page(&sid, "c_idle", HistoryPageQuery::Latest { limit: 10 }, None)
        .await
        .unwrap();
    assert!(
        child_page.messages.iter().any(|m| {
            m.role == "user" && m.text == "Investigate schema v7 delegation"
        }),
        "child history page must project delegation_assigned prompt as user message: {:?}",
        child_page.messages
    );
    assert!(
        child_page.messages.iter().all(|m| m.role != "event"),
        "raw role=event must never leak into child history page: {:?}",
        child_page.messages
    );

    let main_page = ctrl
        .read_messages_page(&sid, "main", HistoryPageQuery::Latest { limit: 20 }, None)
        .await
        .unwrap();
    assert!(
        main_page.messages.iter().all(|m| m.role != "event"),
        "internal runtime events must never leak into main history page: {:?}",
        main_page.messages
    );

    // 3. Timeline catalog for child surfaces the delegated prompt.
    let child_catalog = ctrl.read_timeline_catalog(&sid, "c_idle").await.unwrap();
    assert!(
        child_catalog
            .iter()
            .any(|e| e.preview.contains("Investigate schema v7 delegation")),
        "child timeline catalog must include delegated prompt: {child_catalog:?}"
    );

    // 4. Full transcript export path (`read_all_messages_with_last_model_indexed`) matches.
    let (child_all, _) =
        read_all_messages_with_last_model_indexed(&*st.session, "c_idle", Some(&st.gate))
            .unwrap();
    assert!(
        child_all.iter().any(|m| {
            m.role == "user" && m.text == "Investigate schema v7 delegation"
        }),
        "offline export path must project child delegation_assigned prompt: {child_all:?}"
    );
    let (main_all, _) =
        read_all_messages_with_last_model_indexed(&*st.session, "main", Some(&st.gate))
            .unwrap();
    assert!(
        main_all.iter().all(|m| m.role != "event"),
        "offline export path must filter out internal runtime events on main: {main_all:?}"
    );

    ctrl.shutdown().await;
}

#[tokio::test]
async fn retry_config_only_watch_reload_updates_profiles_without_models_updated() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let cfg_path = grow_home.path().join("config.toml");
    let base_toml = r#"
[models]
default = "mock/m1"

[provider.mock]
api_backend = "chat_completions"
[provider.mock.options]
api_key = "test-key"
base_url = "http://127.0.0.1:1/v1"

[provider.mock.models.m1]
name = "Mock 1"
context_window = 200000
"#;
    std::fs::write(
        &cfg_path,
        format!("{base_toml}\n[retry]\nmax_attempts = 9\ninitial_delay_ms = 500\nmax_delay_ms = 5000\n"),
    )
    .unwrap();
    let cfg = RuntimeConfig::load_in(grow_home.path(), Some(workspace.path())).unwrap();
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        None,
    );
    let mut rx = ctrl.subscribe();
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-retry-watch".to_owned()),
        ..Default::default()
    })
    .await
    .unwrap();
    while rx.try_recv().is_ok() {}

    std::fs::write(
        &cfg_path,
        format!("{base_toml}\n[retry]\nmax_attempts = 6\ninitial_delay_ms = 250\nmax_delay_ms = 4000\nstream_idle_timeout_ms = 0\n"),
    )
    .unwrap();
    let domains = ctrl
        .reconcile_from_disk_with_hint(WatchDiff {
            config_changed: true,
            skills_changed: false,
            hooks_changed: false,
            agents_changed: false,
        })
        .await
        .unwrap();
    assert_eq!(domains, vec![ConfigDomain::Retry]);

    let mut saw_models_updated = false;
    while let Ok(env) = rx.try_recv() {
        if matches!(env.event, RuntimeEvent::ModelsUpdated(_)) {
            saw_models_updated = true;
        }
    }
    assert!(
        !saw_models_updated,
        "config-only Retry reload must NOT emit RuntimeEvent::ModelsUpdated"
    );
    let updated_cfg = ctrl.config.read().clone();
    assert_eq!(updated_cfg.model_retry.max_attempts, 6);
    assert_eq!(updated_cfg.model_retry.initial_delay_ms, 250);
    assert_eq!(updated_cfg.model_retry.max_delay_ms, 4000);
    assert_eq!(updated_cfg.stream_idle_timeout_ms, None);

    // Hot-reloading `[ui].combine_queued_prompts` and `[goal].verify_completion` must update
    // already-open sessions' gates without requiring a surface rebuild.
    let active_state = ctrl.active_state().await.expect("open session state");
    assert!(!active_state.gate.combine_queued_prompts_enabled());
    assert!(!active_state.gate.goal_verify_completion_enabled());

    std::fs::write(
        &cfg_path,
        format!(
            "{base_toml}\n[retry]\nmax_attempts = 6\ninitial_delay_ms = 250\nmax_delay_ms = 4000\nstream_idle_timeout_ms = 0\n\n[ui]\ncombine_queued_prompts = true\n"
        ),
    )
    .unwrap();
    let ui_domains = ctrl
        .reconcile_from_disk_with_hint(WatchDiff {
            config_changed: true,
            skills_changed: false,
            hooks_changed: false,
            agents_changed: false,
        })
        .await
        .unwrap();
    assert_eq!(ui_domains, vec![ConfigDomain::Ui]);
    assert!(
        active_state.gate.combine_queued_prompts_enabled(),
        "disk hot-reload of [ui].combine_queued_prompts must update open session gate"
    );

    std::fs::write(
        &cfg_path,
        format!(
            "{base_toml}\n[retry]\nmax_attempts = 6\ninitial_delay_ms = 250\nmax_delay_ms = 4000\nstream_idle_timeout_ms = 0\n\n[ui]\ncombine_queued_prompts = false\n\n[goal]\nverify_completion = true\n"
        ),
    )
    .unwrap();
    let perm_ui_domains = ctrl
        .reconcile_from_disk_with_hint(WatchDiff {
            config_changed: true,
            skills_changed: false,
            hooks_changed: false,
            agents_changed: false,
        })
        .await
        .unwrap();
    assert!(perm_ui_domains.contains(&ConfigDomain::Permissions));
    assert!(perm_ui_domains.contains(&ConfigDomain::Ui));
    assert!(!active_state.gate.combine_queued_prompts_enabled());
    assert!(
        active_state.gate.goal_verify_completion_enabled(),
        "disk hot-reload of [goal].verify_completion must update open session gate"
    );

    ctrl.shutdown().await;
}

#[tokio::test]
async fn goal_started_image_only_and_concurrent_title_persistence_invariants() {
    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();

    let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

    // 1. Active Goal via `/goal set` (`set_goal_for`) immediately seeds fallback title,
    //    persists to disk, emits `SessionTitleUpdated`, refines via `run_session_title`,
    //    and agrees across `build_runtime_snapshot` (terminal title) and `list_sessions` (`/resume`).
    let proto = ScriptedProtocol::new(vec![
        Ok(json!({ "text": "Working on goal", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "Image reply", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
        Ok(json!({ "text": "Text follow-up reply", "stop": "stop", "usage": { "input": 10, "output": 5 } })),
    ]);
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg.clone(), Some(proto));
    let mut rx = ctrl.subscribe();

    let snap_goal = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-goal-title".to_owned()),
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(snap_goal.title, "Untitled session");
    assert!(!snap_goal.manual_title);

    ctrl.set_goal_for(
        Some("sess-goal-title"),
        Some(GoalState::new("Ship v3 session naming consistency", None)),
    )
    .await
    .unwrap();

    let mut goal_titles = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while goal_titles.len() < 2 {
            if let Ok(env) = rx.recv().await
                && env.session_id.as_deref() == Some("sess-goal-title")
                && let RuntimeEvent::SessionTitleUpdated {
                    title, is_manual, ..
                } = env.event
            {
                goal_titles.push((title, is_manual));
            }
        }
    })
    .await
    .expect("active set_goal_for must emit fallback + async LLM SessionTitleUpdated");
    assert_eq!(
        goal_titles[0],
        ("Ship v3 session naming consistency".to_owned(), false)
    );
    assert_eq!(goal_titles[1], ("Scripted session title".to_owned(), false));

    let snap_after_goal = ctrl.snapshot_for(Some("sess-goal-title")).await.unwrap();
    assert_eq!(snap_after_goal.title, "Scripted session title");
    assert!(!snap_after_goal.manual_title);
    let listed = ctrl.list_sessions(Some(&ws)).unwrap();
    let entry = listed
        .iter()
        .find(|e| e.meta.id == "sess-goal-title")
        .expect("goal session listed");
    assert_eq!(entry.meta.resolved_title(), Some("Scripted session title"));

    // 2. Non-active Goal (`Paused`) on an untitled session MUST NOT claim title or spawn LLM.
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-paused-goal".to_owned()),
        cwd: Some(ws.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let mut paused_goal = GoalState::new("Paused objective should not trigger LLM", None);
    paused_goal.status = GoalStatus::Paused;
    ctrl.set_goal_for(Some("sess-paused-goal"), Some(paused_goal))
        .await
        .unwrap();
    let paused_st = ctrl.session_state(Some("sess-paused-goal")).await.unwrap();
    assert!(
        !paused_st.title_generation_claimed.load(Ordering::Acquire),
        "Paused set_goal_for must NOT claim title_generation_claimed"
    );
    assert_eq!(paused_st.meta.read().title, None);
    // Snapshot still resolves the Goal objective as a bounded single-line title instead of "Untitled session".
    let paused_snap = ctrl.snapshot_for(Some("sess-paused-goal")).await.unwrap();
    assert_eq!(paused_snap.title, "Paused objective should not trigger LLM");
    assert!(!paused_snap.manual_title);

    // 3. Disjoint two-domain persistence: stale `persist_session_metadata` (`to_non_title_update_patch`)
    //    cannot revert a manual rename, and manual rename cannot clobber concurrent `goal_state`.
    let stale_meta_before_rename = paused_st.meta.read().clone();
    ctrl.rename_session("sess-paused-goal", "Pinned Manual Name")
        .await
        .unwrap();
    // Simulate a stale non-title writer committing an older snapshot with `title: None, manual_title: false`.
    persist_session_metadata(&paused_st.session, &stale_meta_before_rename).await;
    let persisted_after_stale = read_session_meta_in(&grow_home, "sess-paused-goal").unwrap();
    assert_eq!(persisted_after_stale.title.as_deref(), Some("Pinned Manual Name"));
    assert!(persisted_after_stale.has_manual_title());
    assert_eq!(
        persisted_after_stale.goal_state.as_ref().map(|g| g.status),
        Some(GoalStatus::Paused),
        "manual rename title-only patch must preserve goal_state on disk"
    );
    let manual_snap = ctrl.snapshot_for(Some("sess-paused-goal")).await.unwrap();
    assert_eq!(manual_snap.title, "Pinned Manual Name");
    assert!(manual_snap.manual_title);

    // 4. Image-only prompt records display summary in `last_prompt` without consuming
    //    `title_generation_claimed`, so a later text prompt still generates an LLM title.
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-image-only".to_owned()),
        cwd: Some(ws.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    ctrl.submit_prompt_for(
        Some("sess-image-only"),
        vec![ContentPart::image(
            "image/png",
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=",
        )],
        false,
    )
    .await
    .unwrap();
    let img_st = ctrl.session_state(Some("sess-image-only")).await.unwrap();
    assert!(
        !img_st.title_generation_claimed.load(Ordering::Acquire),
        "image-only prompt must NOT consume semantic title claim"
    );
    assert!(
        img_st
            .meta
            .read()
            .last_prompt
            .as_deref()
            .is_some_and(|s| s.contains("image")),
        "image-only prompt must populate last_prompt for /resume visibility: {:?}",
        img_st.meta.read().last_prompt
    );
    let img_meta_disk = read_session_meta_in(&grow_home, "sess-image-only").unwrap();
    assert!(
        img_meta_disk.resolved_title().is_some(),
        "image-only session must resolve a non-empty title on disk"
    );
    // Wait for image-only turn to settle, then send a text prompt -> triggers fallback + LLM title.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if !is_root_conversation_active(&img_st.session) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    ctrl.submit_prompt_for(
        Some("sess-image-only"),
        vec![ContentPart::text("Explain the screenshot error")],
        false,
    )
    .await
    .unwrap();
    let mut img_titles = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while img_titles.len() < 2 {
            if let Ok(env) = rx.recv().await
                && env.session_id.as_deref() == Some("sess-image-only")
                && let RuntimeEvent::SessionTitleUpdated { title, .. } = env.event
            {
                img_titles.push(title);
            }
        }
    })
    .await
    .expect("subsequent text prompt after image-only turn must generate fallback + LLM title");
    assert_eq!(img_titles[0], "Explain the screenshot error");
    assert_eq!(img_titles[1], "Scripted session title");

    ctrl.shutdown().await;
}

#[tokio::test]
async fn goal_create_concurrent_in_flight_title_race_and_cold_disk_resume() {
    struct DelayedTitleProtocol {
        started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        title_reply: String,
    }

    #[async_trait::async_trait]
    impl Protocol for DelayedTitleProtocol {
        async fn stream(
            &self,
            request: Value,
        ) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let raw = request.to_string();
            if raw.contains("generating the session title") {
                self.started.notify_one();
                self.release.notified().await;
                let txt = json!({"session_title": self.title_reply}).to_string();
                return Ok(Box::pin(futures::stream::iter(vec![
                    Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                    Ok(json!({
                        "type": "result",
                        "text": txt,
                        "stop": "stop",
                        "usage": {"input": 5, "output": 5}
                    })),
                ])));
            }
            Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                "type": "result",
                "text": "ok",
                "stop": "stop",
                "usage": {"input": 5, "output": 5}
            }))])))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let cfg_toml = r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
base_url = "http://127.0.0.1:9/v1"
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
"#;
    std::fs::write(grow_home.join("config.toml"), cfg_toml).unwrap();
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();

    // 1. True concurrent race: gated in-flight `run_session_title` racing BOTH `rename_session`
    //    AND `set_goal_for(Active -> Paused)` MUST NOT clobber `title`, `manualTitle`, or `goalState`
    //    on disk, and MUST NOT emit a stale `SessionTitleUpdated`.
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let delayed_proto = Arc::new(DelayedTitleProtocol {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        title_reply: "Late LLM Loser".to_owned(),
    });
    let ctrl_race = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        cfg.clone(),
        Some(delayed_proto),
    );
    let mut rx_race = ctrl_race.subscribe();
    ctrl_race
        .new_session(NewSessionParams {
            session_id: Some("sess-race".to_owned()),
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    ctrl_race
        .set_goal_for(
            Some("sess-race"),
            Some(GoalState::new("Race goal objective", None)),
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .expect("in-flight run_session_title must start");

    // While `run_session_title` is paused mid-flight, rename AND pause the Goal.
    ctrl_race
        .rename_session("sess-race", "Manual Race Winner")
        .await
        .unwrap();
    let mut paused = GoalState::new("Race goal objective", None);
    paused.status = GoalStatus::Paused;
    ctrl_race
        .set_goal_for(Some("sess-race"), Some(paused))
        .await
        .unwrap();
    while rx_race.try_recv().is_ok() {}

    // Release the late sideband completion and wait briefly for it to run and abort cleanly.
    release.notify_one();
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let mut late_emitted = false;
    while let Ok(env) = rx_race.try_recv() {
        if matches!(
            env.event,
            RuntimeEvent::SessionTitleUpdated { ref title, .. } if title == "Late LLM Loser"
        ) {
            late_emitted = true;
        }
    }
    assert!(
        !late_emitted,
        "late in-flight run_session_title must NOT emit after manual rename"
    );
    let race_disk = read_session_meta_in(&grow_home, "sess-race").unwrap();
    assert_eq!(race_disk.title.as_deref(), Some("Manual Race Winner"));
    assert!(race_disk.has_manual_title());
    assert_eq!(
        race_disk.goal_state.as_ref().map(|g| g.status),
        Some(GoalStatus::Paused)
    );

    // 2. Non-active `GoalStatus::Completed` and `GoalStatus::Blocked` in `set_goal_for`
    //    must NOT consume `title_generation_claimed`.
    for (sid, status) in [
        ("sess-completed-goal", GoalStatus::Completed),
        ("sess-blocked-goal", GoalStatus::Blocked),
    ] {
        ctrl_race
            .new_session(NewSessionParams {
                session_id: Some(sid.to_owned()),
                cwd: Some(ws.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut g = GoalState::new("Non-active goal objective", None);
        g.status = status;
        ctrl_race.set_goal_for(Some(sid), Some(g)).await.unwrap();
        let st = ctrl_race.session_state(Some(sid)).await.unwrap();
        assert!(
            !st.title_generation_claimed.load(Ordering::Acquire),
            "{status:?} set_goal_for must NOT claim title_generation_claimed"
        );
        assert_eq!(st.meta.read().title, None);
    }

    // 3. `GoalCommand::Create` driver path: untitled session seeds + refines title;
    //    manually renamed session preserves its manual title.
    let ctrl_create = RuntimeController::new(
        ws.clone(),
        Some(grow_home.clone()),
        cfg.clone(),
        Some(ScriptedProtocol::new(Vec::new())),
    );
    ctrl_create
        .new_session(NewSessionParams {
            session_id: Some("sess-create-goal".to_owned()),
            cwd: Some(ws.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let st_create = ctrl_create
        .session_state(Some("sess-create-goal"))
        .await
        .unwrap();
    let (goal_tx, goal_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut rx_create = ctrl_create.subscribe();
    let driver = spawn_goal_command_driver(
        goal_rx,
        st_create.session_id.clone(),
        Arc::clone(&st_create.session),
        Arc::clone(&st_create.goal),
        Arc::clone(&st_create.behavior),
        Arc::clone(&st_create.meta),
        Arc::clone(&st_create.title_generation_claimed),
        Arc::clone(&st_create.title_persist_mutex),
        Arc::clone(&ctrl_create.config),
        ctrl_create.event_tx.scoped(&st_create.session_id),
        Arc::new(|| {}),
    );
    let (resp_tx, resp_rx) = tokio::sync::oneshot::channel();
    goal_tx
        .send(GoalCommand::Create {
            input: tools::implementations::grow_build::CreateGoalInput {
                objective: "Create goal via tool driver".to_owned(),
                token_budget: None,
            },
            authority: GoalMutationAuthority {
                prompt_id: "p1".to_owned(),
                prompt_index: 0,
                control_revision: 0,
                goal: None,
            },
            respond_to: resp_tx,
        })
        .unwrap();
    resp_rx.await.unwrap().unwrap();
    let mut create_titles = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while create_titles.len() < 2 {
            if let Ok(env) = rx_create.recv().await
                && env.session_id.as_deref() == Some("sess-create-goal")
                && let RuntimeEvent::SessionTitleUpdated { title, .. } = env.event
            {
                create_titles.push(title);
            }
        }
    })
    .await
    .expect("GoalCommand::Create must emit fallback + LLM SessionTitleUpdated");
    assert_eq!(create_titles[0], "Create goal via tool driver");
    assert_eq!(create_titles[1], "Scripted session title");

    // Second `GoalCommand::Create` after manual rename must NOT overwrite `manual_title`.
    ctrl_create
        .rename_session("sess-create-goal", "Keep Manual Goal Title")
        .await
        .unwrap();
    let (resp_tx2, resp_rx2) = tokio::sync::oneshot::channel();
    goal_tx
        .send(GoalCommand::Create {
            input: tools::implementations::grow_build::CreateGoalInput {
                objective: "Another goal objective".to_owned(),
                token_budget: None,
            },
            authority: GoalMutationAuthority {
                prompt_id: "p1".to_owned(),
                prompt_index: 0,
                control_revision: 0,
                goal: None,
            },
            respond_to: resp_tx2,
        })
        .unwrap();
    resp_rx2.await.unwrap().unwrap();
    assert_eq!(
        st_create.meta.read().title.as_deref(),
        Some("Keep Manual Goal Title")
    );
    drop(goal_tx);
    let _ = driver.await;

    ctrl_race.shutdown().await;
    ctrl_create.shutdown().await;

    // 4. Cold disk resume via `load_session` on a fresh `RuntimeController`:
    //    - Legacy Goal-only session (`title = None`, `last_prompt = None`) gets clean
    //      single-line `snapshot.title`, `manual_title = false`, and unclaimed title slot.
    //    - Manually renamed disk session (`sess-race`) gets `snapshot.manual_title = true`.
    let srv = open_maintenance_server(&grow_home).unwrap();
    let mut legacy_meta = GrowSessionMeta::new("sess-legacy-goal", &ws);
    legacy_meta.goal_state = Some(GoalState::new("Legacy Goal\n  Line 2", None));
    let mut create_opts = solaris_agent::CreateSessionOptions::new("maintenance");
    create_opts.session_id = Some("sess-legacy-goal".to_owned());
    create_opts.metadata = Some(legacy_meta.to_metadata_value());
    let legacy_sess = srv.create_session(create_opts).await.unwrap();
    legacy_sess.close().await;
    srv.close().await;

    let ctrl_cold = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, None);
    let legacy_snap = ctrl_cold
        .load_session("sess-legacy-goal")
        .await
        .unwrap();
    assert_eq!(legacy_snap.title, "Legacy Goal Line 2");
    assert!(!legacy_snap.manual_title);
    let legacy_st = ctrl_cold
        .session_state(Some("sess-legacy-goal"))
        .await
        .unwrap();
    assert!(
        !legacy_st.title_generation_claimed.load(Ordering::Acquire),
        "legacy Goal-only session with title = None must keep title_generation_claimed false on cold load"
    );

    let manual_snap = ctrl_cold
        .load_session("sess-race")
        .await
        .unwrap();
    assert_eq!(manual_snap.title, "Manual Race Winner");
    assert!(manual_snap.manual_title);
    let manual_st = ctrl_cold.session_state(Some("sess-race")).await.unwrap();
    assert!(manual_st.title_generation_claimed.load(Ordering::Acquire));

    ctrl_cold.shutdown().await;
}

#[test]
fn sanitize_upstream_error_message_preserves_word_breaks_and_strips_terminal_controls() {
    assert_eq!(
        sanitize_upstream_error_message("col1\tcol2\rline2"),
        Some("col1 col2 line2".to_owned())
    );
    assert_eq!(
        sanitize_upstream_error_message("a\x0bb\x0cc\r\nd\u{0085}e"),
        Some("a b c d e".to_owned())
    );
    assert_eq!(
        sanitize_upstream_error_message(
            "\x1b[31mInvalid schema\tfor\rtool foo\x1b[0m \x1b]52;c;ZGF0YQ==\x07\u{202E}ok\x00"
        ),
        Some("Invalid schema for tool foo ok".to_owned())
    );
    assert_eq!(
        sanitize_upstream_error_message("\x1b[31m  \t\r\n \x1b[0m\u{200F}"),
        None
    );
}

#[test]
fn format_turn_failed_watch_message_and_detail_cover_solaris_v1_1_upstream_diagnostics() {
    // 1. SSE `model-error` with `upstream.type = invalid_request` + safety prose.
    let sse_cyber = json!({
        "type": "turn_failed",
        "code": "model-error",
        "details": {
            "upstream": {
                "type": "invalid_request",
                "message": "This content was flagged for possible cybersecurity risk."
            }
        }
    });
    let sse_msg = format_turn_failed_watch_message(&sse_cyber, "model-error");
    assert_eq!(
        sse_msg,
        "invalid_request — This content was flagged for possible cybersecurity risk."
    );
    assert_eq!(
        format_turn_failed_detail("model-error", &sse_msg),
        "[model-error] invalid_request — This content was flagged for possible cybersecurity risk."
    );

    // 2. HTTP 400 `invalid-request` with `status`, `upstream.type`, `upstream.code`, and ANSI/CR/tab `message`.
    let http_400 = json!({
        "type": "turn_failed",
        "code": "invalid-request",
        "details": {
            "status": 400,
            "upstream": {
                "type": "invalid_request_error",
                "code": "invalid_schema",
                "message": "\x1b[31mInvalid schema\tfor\rtool foo\x1b[0m"
            }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&http_400, "invalid-request"),
        "HTTP 400, invalid_request_error, invalid_schema — Invalid schema for tool foo"
    );

    // 3. Deduplicates `upstream.code == upstream.type` and suppresses `upstream.message == upstream.type`.
    let dedup_ev = json!({
        "type": "turn_failed",
        "code": "invalid-request",
        "details": {
            "status": 400,
            "upstream": {
                "type": "invalid_request",
                "code": "INVALID_REQUEST",
                "message": "invalid_request"
            }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&dedup_ev, "invalid-request"),
        "HTTP 400, invalid_request"
    );

    // 4. `raw_msg == det` does not produce `"foo (foo)"`.
    let raw_eq_det = json!({
        "type": "turn_failed",
        "code": "model-error",
        "error": {
            "message": "invalid_request",
            "details": {
                "upstream": { "type": "invalid_request" }
            }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&raw_eq_det, "model-error"),
        "invalid_request"
    );

    // 5. Message-only `upstream` (no metadata) omits `" — "` prefix.
    let msg_only = json!({
        "type": "turn_failed",
        "code": "model-error",
        "details": {
            "upstream": { "message": "upstream overloaded briefly" }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&msg_only, "model-error"),
        "upstream overloaded briefly"
    );

    // 6. `transport` (`http-response-5xx`), `rate-limit`, `model-auth`, and 2xx non-SSE `invalid-stream`.
    let transport_v11 = json!({
        "type": "turn_failed",
        "code": "transport",
        "details": {
            "transport": { "source": "http-response-5xx", "status": 502, "elapsedMs": 420 },
            "upstream": { "type": "bad_gateway", "message": "upstream nginx 502" }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&transport_v11, "transport"),
        "http-response-5xx, HTTP 502, bad_gateway, 420ms — upstream nginx 502"
    );

    let rate_limit_v11 = json!({
        "type": "turn_failed",
        "code": "rate-limit",
        "details": {
            "status": 429,
            "retryAfterMs": 2000,
            "upstream": { "code": "rate_limit_exceeded", "message": "RPM quota exhausted" }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&rate_limit_v11, "rate-limit"),
        "HTTP 429, rate_limit_exceeded, retry after 2s — RPM quota exhausted"
    );

    let invalid_stream_2xx = json!({
        "type": "turn_failed",
        "code": "invalid-stream",
        "details": {
            "status": 200,
            "code": "unexpected-content-type",
            "upstream": { "type": "proxy_error", "code": "unexpected-content-type", "message": "gateway returned JSON" }
        }
    });
    assert_eq!(
        format_turn_failed_watch_message(&invalid_stream_2xx, "invalid-stream"),
        "HTTP 200, proxy_error, unexpected-content-type — gateway returned JSON"
    );

    // 7. Canonical `format_turn_failed_detail` fallback for `model-auth`.
    assert_eq!(
        format_turn_failed_detail("model-auth", "model-auth"),
        "[model-auth] Model provider authentication failed"
    );
    assert_eq!(
        format_turn_failed_detail("model-auth", "HTTP 401 — Incorrect API key provided"),
        "[model-auth] HTTP 401 — Incorrect API key provided"
    );
}

#[tokio::test]
async fn solaris_v1_1_real_http_upstream_errors_propagate_to_turn_failed_and_watchdog() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let req_count = Arc::new(AtomicUsize::new(0));
    let req_c = Arc::clone(&req_count);

    let srv = std::thread::spawn(move || {
        while !stop_c.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).is_err() {
                continue;
            }
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body_bytes = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body_bytes);
            let body_str = String::from_utf8_lossy(&body_bytes);

            let resp = if body_str.contains("generating the session title") {
                let sse = format!(
                    "data: {}\n\ndata: {}\n\n",
                    json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": r#"{"session_title":"Error Test"}"#}),
                    json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 10, "output_tokens": 5}}}),
                );
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                )
            } else {
                match req_c.fetch_add(1, Ordering::SeqCst) {
                    // Turn 1: SSE error frame (`type: "invalid_request"` + cyber_policy message).
                    0 => {
                        let sse = format!(
                            "event: error\ndata: {}\n\n",
                            json!({
                                "type": "error",
                                "error": {
                                    "type": "invalid_request",
                                    "code": "cyber_policy",
                                    "message": "This content was flagged for possible cybersecurity risk."
                                }
                            })
                        );
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        )
                    }
                    // Turn 2: HTTP 400 JSON error containing ANSI + tab + CR in `message`.
                    _ => {
                        let payload = json!({
                            "error": {
                                "type": "invalid_request_error",
                                "code": "invalid_schema",
                                "message": "\x1b[31mInvalid schema\tfor\rtool foo\x1b[0m"
                            }
                        })
                        .to_string();
                        format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            payload.len(),
                            payload
                        )
                    }
                }
            };
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("grow-home");
    let ws = dir.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
[models]
default = "openai/gpt-5"

[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "http://{addr}/v1"
api_key = "sk-test"

[provider.openai.models."gpt-5"]
model = "gpt-5"
context_window = 200000
"#
        ),
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, None);
    let mut rx = ctrl.subscribe();
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-v11-upstream-errors".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    // Turn 1: SSE error frame -> live TurnFailed AND watchdog query_prompt_status_for match.
    ctrl.submit_prompt(vec![ContentPart::text("trigger sse cyber error")], false)
        .await
        .unwrap();
    let mut failed1: Option<(String, String, String)> = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            && let RuntimeEvent::TurnFailed {
                turn_id,
                code,
                message,
                ..
            } = env.event
        {
            failed1 = Some((turn_id, code, message));
            break;
        }
    }
    let (tid1, code1, msg1) = failed1.expect("expected TurnFailed for SSE error frame");
    assert_eq!(code1, "model-error");
    assert_eq!(
        msg1,
        "invalid_request, cyber_policy — This content was flagged for possible cybersecurity risk."
    );
    let expected_detail1 = format_turn_failed_detail(&code1, &msg1);
    let watchdog1 = ctrl
        .query_prompt_status_for(Some("sess-v11-upstream-errors"), Some(&tid1))
        .await;
    assert_eq!(
        watchdog1,
        Some(PromptStatusSnapshot::Terminal {
            stop_reason: "error".to_owned(),
            agent_result: Some(expected_detail1),
        })
    );

    // Turn 2: HTTP 400 JSON error -> ANSI/tab/CR stripped identically in live & watchdog paths.
    ctrl.submit_prompt(vec![ContentPart::text("trigger http 400 error")], false)
        .await
        .unwrap();
    let mut failed2: Option<(String, String, String)> = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            && let RuntimeEvent::TurnFailed {
                turn_id,
                code,
                message,
                ..
            } = env.event
        {
            failed2 = Some((turn_id, code, message));
            break;
        }
    }
    let (tid2, code2, msg2) = failed2.expect("expected TurnFailed for HTTP 400 JSON error");
    assert_eq!(code2, "invalid-request");
    assert_eq!(
        msg2,
        "HTTP 400, invalid_request_error, invalid_schema — Invalid schema for tool foo"
    );
    assert!(!msg2.contains('\x1b'));
    assert!(!msg2.contains('\t'));
    assert!(!msg2.contains('\r'));
    let expected_detail2 = format_turn_failed_detail(&code2, &msg2);
    let watchdog2 = ctrl
        .query_prompt_status_for(Some("sess-v11-upstream-errors"), Some(&tid2))
        .await;
    assert_eq!(
        watchdog2,
        Some(PromptStatusSnapshot::Terminal {
            stop_reason: "error".to_owned(),
            agent_result: Some(expected_detail2),
        })
    );

    ctrl.shutdown().await;
    stop.store(true, Ordering::SeqCst);
    let _ = srv.join();
}

#[tokio::test]
async fn solaris_v1_1_real_http_invalid_request_overflow_triggers_blocking_compaction_and_completes()
 {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn collect_strings(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => {
                out.push_str(s);
                out.push('\n');
            }
            Value::Array(arr) => {
                for item in arr {
                    collect_strings(item, out);
                }
            }
            Value::Object(map) => {
                for val in map.values() {
                    collect_strings(val, out);
                }
            }
            _ => {}
        }
    }

    fn responses_sse_text(text: &str) -> String {
        format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "delta": text}),
            json!({"type": "response.completed", "response": {"status": "completed", "usage": {"input_tokens": 50, "output_tokens": 10}}}),
        )
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let main_step = Arc::new(AtomicUsize::new(0));
    let step_c = Arc::clone(&main_step);
    let compaction_hits = Arc::new(AtomicUsize::new(0));
    let comp_c = Arc::clone(&compaction_hits);

    let srv = std::thread::spawn(move || {
        while !stop_c.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).is_err() {
                continue;
            }
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body_bytes = vec![0u8; content_len];
            let _ = reader.read_exact(&mut body_bytes);
            let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
            let mut plain_text = String::new();
            collect_strings(&body, &mut plain_text);

            let resp = if plain_text.contains("generating the session title") {
                let sse = responses_sse_text(r#"{"session_title":"Overflow Parity"}"#);
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                )
            } else if plain_text.contains("<context_units>") {
                comp_c.fetch_add(1, Ordering::SeqCst);
                let mut unit_ids: Vec<String> = Vec::new();
                for tok in plain_text.split_whitespace() {
                    let clean =
                        tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                    if clean.starts_with("u_")
                        && !clean[2..].is_empty()
                        && clean[2..].chars().all(|c| c.is_ascii_digit())
                        && !unit_ids.iter().any(|u| u == clean)
                    {
                        unit_ids.push(clean.to_owned());
                    }
                }
                let start_u = unit_ids
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "u_1".to_owned());
                let end_u = unit_ids.last().cloned().unwrap_or_else(|| start_u.clone());
                let plan = json!({
                    "spans": [{
                        "action": "compact",
                        "startUnitId": start_u,
                        "endUnitId": end_u,
                        "summary": "Seed turns compacted after invalid_request overflow.",
                        "preservedRefs": []
                    }]
                })
                .to_string();
                let sse = responses_sse_text(&plan);
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                )
            } else {
                match step_c.fetch_add(1, Ordering::SeqCst) {
                    // Seed turns 1..3 so history has compactable units.
                    0 => {
                        let sse = responses_sse_text("Seed reply 1 with enough context.");
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        )
                    }
                    1 => {
                        let sse = responses_sse_text("Seed reply 2 with more context.");
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        )
                    }
                    // Turn 3 attempt 1: HTTP 400 with `type: "invalid_request"` + overflow prose.
                    2 => {
                        let payload = json!({
                            "error": {
                                "type": "invalid_request",
                                "message": "prompt is too long: 150000 tokens > 128000 maximum"
                            }
                        })
                        .to_string();
                        format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            payload.len(),
                            payload
                        )
                    }
                    // Turn 3 retry after blocking compaction succeeds cleanly.
                    _ => {
                        let sse = responses_sse_text("Recovered after blocking compaction.");
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        )
                    }
                }
            };
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("grow-home");
    let ws = dir.path().join("workspace");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
[models]
default = "openai/gpt-5"

[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "http://{addr}/v1"
api_key = "sk-test"

[provider.openai.models."gpt-5"]
model = "gpt-5"
context_window = 200000
"#
        ),
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(&home, Some(&ws)).unwrap();
    let ctrl = RuntimeController::new(ws.clone(), Some(home.clone()), cfg, None);
    let mut rx = ctrl.subscribe();
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-v11-overflow-parity".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    for seed_prompt in ["Seed turn 1", "Seed turn 2"] {
        ctrl.submit_prompt(vec![ContentPart::text(seed_prompt)], false)
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut done = false;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                && matches!(env.event, RuntimeEvent::TurnCompleted { .. })
            {
                done = true;
                break;
            }
        }
        assert!(done, "seed turn '{seed_prompt}' must complete");
    }

    // Turn 3 triggers HTTP 400 `type: "invalid_request"` overflow -> blocking compaction -> completes!
    ctrl.submit_prompt(
        vec![ContentPart::text("Turn 3 triggers invalid_request overflow")],
        false,
    )
    .await
    .unwrap();
    let mut saw_compaction_settled = false;
    let mut saw_turn_completed = false;
    let mut saw_turn_failed: Option<(String, String)> = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
        {
            match env.event {
                RuntimeEvent::CompactionSettled {
                    compacted: true, ..
                } => saw_compaction_settled = true,
                RuntimeEvent::TurnCompleted { .. } => {
                    saw_turn_completed = true;
                    break;
                }
                RuntimeEvent::TurnFailed { code, message, .. } => {
                    saw_turn_failed = Some((code, message));
                    break;
                }
                _ => {}
            }
        }
    }
    assert!(
        saw_turn_failed.is_none(),
        "invalid_request overflow must recover via compaction, not fail: {saw_turn_failed:?}"
    );
    assert!(
        saw_compaction_settled && compaction_hits.load(Ordering::SeqCst) >= 1,
        "expected Solaris v1.1.0 blocking compaction on invalid_request overflow"
    );
    assert!(
        saw_turn_completed,
        "turn 3 must complete cleanly after blocking compaction"
    );

    ctrl.shutdown().await;
    stop.store(true, Ordering::SeqCst);
    let _ = srv.join();
}

#[tokio::test]
async fn cancelled_streaming_turn_replays_v1_5_partial_output_without_polluting_next_llm_request() {
    struct CancelablePartialProtocol {
        hold_first_turn: std::sync::atomic::AtomicBool,
        hold_notify: Arc<tokio::sync::Notify>,
        seen_turn_payloads: Arc<parking_lot::Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl Protocol for CancelablePartialProtocol {
        async fn stream(
            &self,
            request: Value,
        ) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let req_str = request.to_string();
            if req_str.contains("generating the session title") {
                let text = r#"{"session_title":"Partial Cancel Replay"}"#;
                return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                    "type": "result",
                    "text": text,
                    "stop": "stop",
                    "usage": { "input": 1, "output": 1 }
                }))])));
            }
            if req_str.contains("Write ONE sentence recap body") {
                return Ok(Box::pin(futures::stream::iter(vec![Ok(json!({
                    "type": "result",
                    "text": "Recap body.",
                    "stop": "stop",
                    "usage": { "input": 1, "output": 1 }
                }))])));
            }
            self.seen_turn_payloads.lock().push(req_str);
            if self
                .hold_first_turn
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                let hold = Arc::clone(&self.hold_notify);
                let stream = futures::stream::unfold(0u8, move |step| {
                    let hold = Arc::clone(&hold);
                    async move {
                        match step {
                            0 => Some((
                                Ok(json!({
                                    "type": "delta",
                                    "kind": "reasoning",
                                    "text": "Planning bounded anchor..."
                                })),
                                1,
                            )),
                            1 => Some((
                                Ok(json!({
                                    "type": "delta",
                                    "kind": "text",
                                    "text": "Halfway streamed before Esc"
                                })),
                                2,
                            )),
                            _ => {
                                hold.notified().await;
                                None
                            }
                        }
                    }
                });
                return Ok(Box::pin(stream));
            }

            Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({
                    "type": "delta",
                    "kind": "text",
                    "text": "Complete Turn 2 answer"
                })),
                Ok(json!({
                    "type": "result",
                    "text": "Complete Turn 2 answer",
                    "stop": "stop",
                    "usage": { "input": 12, "output": 6 }
                })),
            ])))
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let grow_home = tmp.path().join("grow-home");
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&grow_home).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(
        grow_home.join("config.toml"),
        r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
"#,
    )
    .unwrap();

    let seen_payloads = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let proto = Arc::new(CancelablePartialProtocol {
        hold_first_turn: std::sync::atomic::AtomicBool::new(true),
        hold_notify: Arc::new(tokio::sync::Notify::new()),
        seen_turn_payloads: Arc::clone(&seen_payloads),
    });
    let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
    let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
    let mut rx = ctrl.subscribe();
    let sid = "sess-v15-partial-replay".to_owned();
    ctrl.new_session(NewSessionParams {
        session_id: Some(sid.clone()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(
        vec![ContentPart::text("Explain Solaris v1.5 partialOutput")],
        false,
    )
    .await
    .unwrap();

    let mut saw_reasoning = false;
    let mut saw_text = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && (!saw_reasoning || !saw_text) {
        if let Ok(Ok(env)) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
        {
            match env.event {
                RuntimeEvent::ReasoningDelta { delta, .. }
                    if delta.contains("Planning bounded anchor") =>
                {
                    saw_reasoning = true;
                }
                RuntimeEvent::TextDelta { delta, .. }
                    if delta.contains("Halfway streamed before Esc") =>
                {
                    saw_text = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_reasoning && saw_text, "expected live streaming deltas before cancel");

    ctrl.cancel_turn(false).await.unwrap();
    let mut saw_cancelled = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            && matches!(env.event, RuntimeEvent::TurnCancelled { .. })
        {
            saw_cancelled = true;
            break;
        }
    }
    assert!(saw_cancelled, "expected TurnCancelled watch event");

    let page1 = ctrl
        .read_messages_page(&sid, "main", HistoryPageQuery::Latest { limit: 20 }, None)
        .await
        .unwrap();
    assert_eq!(page1.messages.len(), 2);
    assert_eq!(page1.messages[0].role, "user");
    assert_eq!(page1.messages[0].text, "Explain Solaris v1.5 partialOutput");
    assert_eq!(page1.messages[1].role, "assistant");
    assert!(page1.messages[1].synthetic);
    assert_eq!(
        page1.messages[1].reasoning.as_deref(),
        Some("Planning bounded anchor...")
    );
    assert_eq!(page1.messages[1].text, "Halfway streamed before Esc");

    // Submit Turn 2: cancelled partialOutput MUST NOT enter Turn 2's LLM projection!
    ctrl.submit_prompt(vec![ContentPart::text("Follow-up after cancel")], false)
        .await
        .unwrap();
    let mut saw_turn2_completed = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
            && matches!(env.event, RuntimeEvent::TurnCompleted { .. })
        {
            saw_turn2_completed = true;
            break;
        }
    }
    assert!(saw_turn2_completed, "Turn 2 must complete");

    let turn2_payload = seen_payloads.lock().last().cloned().unwrap_or_default();
    assert!(
        !turn2_payload.contains("Halfway streamed before Esc")
            && !turn2_payload.contains("Planning bounded anchor"),
        "display-only TurnPartialOutput must never pollute future LLM projections"
    );

    let page2 = ctrl
        .read_messages_page(&sid, "main", HistoryPageQuery::Latest { limit: 20 }, None)
        .await
        .unwrap();
    assert_eq!(page2.messages.len(), 4);
    assert_eq!(page2.messages[0].text, "Explain Solaris v1.5 partialOutput");
    assert_eq!(page2.messages[1].text, "Halfway streamed before Esc");
    assert_eq!(page2.messages[2].text, "Follow-up after cancel");
    assert_eq!(page2.messages[3].text, "Complete Turn 2 answer");

    let older_page = ctrl
        .read_messages_page(
            &sid,
            "main",
            HistoryPageQuery::Before {
                before_index: 1,
                limit: 10,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(older_page.messages.len(), 2);
    assert_eq!(older_page.messages[0].text, "Explain Solaris v1.5 partialOutput");
    assert_eq!(older_page.messages[1].text, "Halfway streamed before Esc");

    ctrl.shutdown().await;

    let offline = crate::storage::inspect_session_transcript_in(&grow_home, &sid).unwrap();
    let main_conv = offline
        .conversations
        .iter()
        .find(|c| c.conversation_id == "main")
        .unwrap();
    assert_eq!(main_conv.messages.len(), 4);
    assert_eq!(main_conv.messages[1].text, "Halfway streamed before Esc");
    assert_eq!(
        main_conv.messages[1].reasoning.as_deref(),
        Some("Planning bounded anchor...")
    );
}

#[test]
fn model_error_policy_promotes_vendor_overflow_to_compact_and_surfaces_request_id() {
    let gate = LiveToolGateState::new(
        PermissionMode::AlwaysApprove,
        None,
        Default::default(),
        None,
    );
    let policy = build_model_error_policy(Arc::clone(&gate));
    let ModelErrorPolicy::Custom(ref cb) = policy else {
        panic!("expected custom ModelErrorPolicy");
    };

    let raw = solaris_agent::UpstreamRawError {
        http_status: Some(400),
        content_type: Some("application/json".to_owned()),
        retry_after: None,
        request_id: Some("req_vendor_ctx_99".to_owned()),
        body: Some(
            r#"{"error":{"message":"This model's maximum context length is 128000 tokens"}}"#
                .to_owned(),
        ),
        truncated: false,
        json: None,
        cause: None,
    };
    let base_ctx = ModelErrorContext {
        session_id: "s1".to_owned(),
        conversation_id: "main".to_owned(),
        turn_id: Some("t1".to_owned()),
        profile_id: "grow".to_owned(),
        purpose: ModelErrorPurpose::Turn,
        request_ref: "req_ref_1".to_owned(),
        model: "openai/gpt-5".to_owned(),
        provider_id: "openai".to_owned(),
        protocol: solaris_agent::ModelProtocol::ChatCompletions,
        attempt_number: 1,
        max_attempts: 3,
        had_delta: false,
        retry_on_mid_stream: false,
        overflow_compacted: false,
        compaction_available: true,
        error: ModelErrorSnapshot {
            code: "invalid-request".to_owned(),
            message: "invalid-request".to_owned(),
            retryable: false,
            retry_after_ms: 0,
            details: Some(json!({ "status": 400 })),
            raw: Some(raw),
        },
        default_decision: DefaultModelErrorDecision::Fail,
    };

    assert_eq!(cb(&base_ctx), ModelErrorDecision::CompactAndRetry);
    let retry_diag = gate.get_request_error_diag("main", "req_ref_1");
    assert_eq!(
        append_request_id_diagnostic("Retrying attempt".to_owned(), retry_diag),
        "Retrying attempt [request_id: req_vendor_ctx_99]"
    );
    let turn_diag = gate.take_turn_error_diag("main", "t1");
    assert_eq!(
        append_request_id_diagnostic("Provider rejected request".to_owned(), turn_diag),
        "Provider rejected request [request_id: req_vendor_ctx_99]"
    );
    // Taking turn_diag consumes `(main, t1)` so subsequent turns never inherit stale trace IDs.
    assert!(gate.take_turn_error_diag("main", "t1").is_none());

    // Sideband Probe / Compaction errors must NOT pollute turn-scoped diagnostics.
    for non_turn_purpose in [ModelErrorPurpose::Probe, ModelErrorPurpose::Compaction] {
        let mut sideband_ctx = base_ctx.clone();
        sideband_ctx.purpose = non_turn_purpose;
        sideband_ctx.turn_id = Some("t_sideband".to_owned());
        sideband_ctx.request_ref = "req_sideband".to_owned();
        let _ = cb(&sideband_ctx);
        assert!(
            gate.take_turn_error_diag("main", "t_sideband").is_none(),
            "non-Turn purpose {non_turn_purpose:?} must never populate turn_error_diags"
        );
        assert!(
            gate.get_request_error_diag("main", "req_sideband").is_some(),
            "request-scoped retry diagnostic remains available by exact request_ref"
        );
    }

    // Explicit turn lifecycle cleanup (`turn_started` / `turn_completed` / `turn_cancelled`)
    // evicts `(cid, tid)` diagnostics so later turns (`t2`) stay isolated.
    let mut t1_transient = base_ctx.clone();
    t1_transient.request_ref = "req_t1_transient".to_owned();
    let _ = cb(&t1_transient);
    gate.clear_turn_error_diag("main", "t1");
    assert!(gate.take_turn_error_diag("main", "t1").is_none());
    assert!(gate.take_turn_error_diag("main", "t2").is_none());

    let mut already_compacted = base_ctx.clone();
    already_compacted.overflow_compacted = true;
    assert_eq!(cb(&already_compacted), ModelErrorDecision::Default);

    let mut quota_ctx = base_ctx;
    quota_ctx.error.details = Some(json!({
        "status": 429,
        "upstream": { "code": "insufficient_quota", "message": "Quota exceeded" }
    }));
    quota_ctx.error.code = "rate-limit".to_owned();
    quota_ctx.error.raw = None;
    assert_eq!(cb(&quota_ctx), ModelErrorDecision::Fail);
}

#[tokio::test]
async fn enabled_mcp_locks_tool_discovery_always_for_turn_one_kv_cache_stability() {
    struct InspectToolsProtocol {
        seen_tool_names: Arc<parking_lot::Mutex<Vec<Vec<String>>>>,
    }

    #[async_trait::async_trait]
    impl Protocol for InspectToolsProtocol {
        async fn stream(
            &self,
            request: Value,
        ) -> solaris_agent::Result<solaris_agent::ModelStream> {
            let req_str = request.to_string();
            if !req_str.contains("generating the session title")
                && !req_str.contains("Write ONE sentence recap body")
            {
                let names: Vec<String> = request
                    .pointer("/payload/tools")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|t| {
                                t.pointer("/function/name")
                                    .or_else(|| t.get("name"))
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.seen_tool_names.lock().push(names);
            }
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({"type": "delta", "kind": "text", "text": "ok"})),
                Ok(json!({
                    "type": "result",
                    "text": "ok",
                    "stop": "stop",
                    "usage": { "input": 5, "output": 2 }
                })),
            ])))
        }
    }

    for (case_label, mcp_section, expect_search_tools) in [
        ("no_mcp", "", false),
        (
            "disk_disabled_mcp",
            "\n[mcp_servers.disabled_stdio]\nenabled = false\ncommand = \"nonexistent-mcp-binary-for-test\"\n",
            true,
        ),
        (
            "disk_enabled_mcp",
            "\n[mcp_servers.pending_stdio]\nenabled = true\ncommand = \"nonexistent-mcp-binary-for-test\"\n",
            true,
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let grow_home = tmp.path().join("grow-home");
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&grow_home).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            grow_home.join("config.toml"),
            format!(
                r#"
[provider.test]
api_backend = "chat_completions"

[provider.test.options]
api_key = "sk-test"

[provider.test.models.mock]
display_name = "Mock"
context_window = 64000
{mcp_section}
"#
            ),
        )
        .unwrap();

        let seen_tools = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let proto = Arc::new(InspectToolsProtocol {
            seen_tool_names: Arc::clone(&seen_tools),
        });
        let cfg = RuntimeConfig::load_in(&grow_home, Some(&ws)).unwrap();
        let ctrl = RuntimeController::new(ws.clone(), Some(grow_home.clone()), cfg, Some(proto));
        let mut rx = ctrl.subscribe();
        ctrl.new_session(NewSessionParams {
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
        ctrl.submit_prompt(vec![ContentPart::text("Turn 1 prefix probe")], false)
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) =
                tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
                && matches!(env.event, RuntimeEvent::TurnCompleted { .. })
            {
                break;
            }
        }
        let first_turn_tools = seen_tools.lock().first().cloned().unwrap_or_default();
        assert_eq!(
            first_turn_tools.iter().any(|n| n == "search_tools"),
            expect_search_tools,
            "case={case_label}: unexpected search_tools presence in Turn 1 tools {first_turn_tools:?}"
        );
        ctrl.shutdown().await;
    }
}

#[test]
fn cancelled_partial_output_pagination_enforces_empty_cursors_truncation_and_max_bytes_budget() {
    struct StubHistoryReader {
        summaries: Vec<MessageSummary>,
        raw_messages: Vec<Value>,
        turns: Vec<Value>,
    }

    impl IndexedHistoryReader for StubHistoryReader {
        fn messages_page(
            &self,
            _options: MessagesPageOptions,
        ) -> solaris_agent::Result<MessagesPage> {
            Ok(MessagesPage {
                conversation_id: "main".to_owned(),
                branch_id: Some("b_main".to_owned()),
                commit_seq: 1,
                total_messages: self.raw_messages.len(),
                items: self.raw_messages.clone(),
                has_older: false,
                has_newer: false,
            })
        }

        fn message_summaries(
            &self,
            _options: MessageSummariesOptions,
        ) -> solaris_agent::Result<MessageSummaryPage> {
            Ok(MessageSummaryPage {
                conversation_id: "main".to_owned(),
                branch_id: Some("b_main".to_owned()),
                commit_seq: 1,
                total_messages: self.summaries.len(),
                total_matching: self.summaries.len(),
                items: self.summaries.clone(),
                next_cursor: None,
            })
        }

        fn artifact_source(
            &self,
            _artifact_ref: &str,
            _branch_id: Option<&str>,
        ) -> solaris_agent::Result<Option<ArtifactSource>> {
            Ok(None)
        }

        fn tool_facts_by_refs(
            &self,
            _call_refs: &[&str],
            _options: ToolFactsByRefsOptions,
        ) -> solaris_agent::Result<ToolFactsByRefsResult> {
            Ok(ToolFactsByRefsResult {
                items: Vec::new(),
                missing: Vec::new(),
                commit_seq: 1,
            })
        }

        fn turns(&self, _conversation_id: &str) -> solaris_agent::Result<Vec<Value>> {
            Ok(self.turns.clone())
        }
    }

    // Case A: zero stored non-tool messages + 1 truncated cancelled TurnPartialOutput.
    let empty_po = TurnPartialOutput {
        text: "partial draft".to_owned(),
        blocks: vec![
            PartialOutputBlock::Reasoning {
                text: "thinking...".to_owned(),
            },
            PartialOutputBlock::Text {
                text: "partial draft".to_owned(),
            },
        ],
        request_ref: "req_cancel_0".to_owned(),
        attempt: 1,
        after_message_index: None,
        truncated: true,
    };
    let empty_reader = StubHistoryReader {
        summaries: Vec::new(),
        raw_messages: Vec::new(),
        turns: vec![json!({
            "turnId": "t_cancel_0",
            "status": "cancelled",
            "completedAt": "2026-12-17T01:00:00Z",
            "partialOutput": empty_po.to_json(),
        })],
    };

    let latest_only = read_messages_page_indexed(
        &empty_reader,
        "sess_a",
        "main",
        HistoryPageQuery::Latest { limit: 10 },
        None,
        None,
    )
    .unwrap();
    assert_eq!(latest_only.messages.len(), 1);
    assert!(latest_only.messages[0].synthetic);
    assert!(
        latest_only.messages[0]
            .text
            .ends_with("… [partial output truncated]"),
        "truncated TurnPartialOutput must surface explicit truncation suffix: {:?}",
        latest_only.messages[0].text
    );
    assert!(!latest_only.has_older);
    assert!(!latest_only.has_newer);

    let before_zero = read_messages_page_indexed(
        &empty_reader,
        "sess_a",
        "main",
        HistoryPageQuery::Before {
            before_index: 0,
            limit: 10,
        },
        None,
        None,
    )
    .unwrap();
    assert!(
        before_zero.messages.is_empty() && !before_zero.has_older,
        "Before(0) when non_tool is empty must return empty so infinite scroll never loops"
    );

    let after_zero = read_messages_page_indexed(
        &empty_reader,
        "sess_a",
        "main",
        HistoryPageQuery::After {
            after_index: 0,
            limit: 10,
        },
        None,
        None,
    )
    .unwrap();
    assert!(after_zero.messages.is_empty() && !after_zero.has_newer);

    // Case B: stored messages + large 24 KiB cancelled partialOutput interleaved under 4 KiB max_bytes.
    let mk_summary = |index: u64, role: &str| MessageSummary {
        index,
        role: role.to_owned(),
        event: None,
        turn_id: None,
        created_at: None,
        has_tool_calls: false,
        tool_call_count: 0,
        content_bytes: 120,
        preview: "msg".to_owned(),
        call_ref: None,
        name: None,
        is_error: None,
    };
    let large_partial = "P".repeat(24 * 1024);
    let big_po = TurnPartialOutput {
        text: large_partial.clone(),
        blocks: vec![PartialOutputBlock::Text {
            text: large_partial,
        }],
        request_ref: "req_cancel_big".to_owned(),
        attempt: 1,
        after_message_index: Some(2),
        truncated: false,
    };
    let budgeted_reader = StubHistoryReader {
        summaries: vec![
            mk_summary(0, "user"),
            mk_summary(1, "assistant"),
            mk_summary(2, "user"),
        ],
        raw_messages: vec![
            json!({ "index": 0, "role": "user", "content": "first user prompt" }),
            json!({ "index": 1, "role": "assistant", "content": "first assistant reply" }),
            json!({ "index": 2, "role": "user", "content": "second user prompt" }),
        ],
        turns: vec![json!({
            "turnId": "t_cancel_big",
            "status": "cancelled",
            "partialOutput": big_po.to_json(),
        })],
    };

    let budgeted_page = read_messages_page_indexed(
        &budgeted_reader,
        "sess_b",
        "main",
        HistoryPageQuery::Latest { limit: 10 },
        Some(4096),
        None,
    )
    .unwrap();
    // Budget trim runs AFTER interleaving the 24 KiB partial output, dropping older items down to 1 item.
    assert_eq!(budgeted_page.messages.len(), 1);
    assert!(budgeted_page.messages[0].synthetic);
    assert!(budgeted_page.has_older);
    // With only the synthetic partial retained in the trimmed tail, real cursor fallback stays aligned to anchor 2.
    assert_eq!(budgeted_page.oldest_index, Some(2));
    assert_eq!(budgeted_page.newest_index, Some(2));
}
