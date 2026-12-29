//! End-to-end integration tests for `grow-runtime`:
//! 1. Multi-protocol BYOK config + `new_session` + `VolumeLock` multi-terminal isolation (`VolumeLocked`);
//! 2. Real local tool execution (`search_replace`) + `PermissionMode::Ask` dynamic approval gate + Unified Diff preview;
//! 3. Live `WatchStream` projection (`ReasoningDelta`, `TextDelta`, `TurnCompleted`) + `/btw` `probe()` sideband;
//! 4. Behavior switching (`Normal` ↔ `Plan` tool narrowing via Solaris `Directive`);
//! 5. CoW `/fork` (`fork_session`) and conversation-timeline `/rewind` (`rewind_session`);
//! 6. Host `DraftQueue` edit-hold + idle drain + `/trajectory` local HTTP viewer.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grow_runtime::{
    BehaviorId, ContentPart, FileToolsetMode, GoalStatus, InteractionPrompt, InteractionResolution,
    NewSessionParams, PermissionMode, ProviderProtocol, ReasoningEffort, ResolvedModelEntry,
    RuntimeConfig, RuntimeController, RuntimeEvent, StorageError, ToolCallLifecycle,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use solaris_agent::{ModelStream, Protocol};
use tokio::sync::Notify;

#[ctor::ctor]
fn install_rustls_provider() {
    diagnostics::tls::install_ring_provider_once();
}

struct ScriptedProtocol {
    queue: Mutex<VecDeque<Value>>,
    probe_reply: String,
    requests: Mutex<Vec<Value>>,
    slow_gate: Option<(Arc<Notify>, Arc<Notify>)>,
}

impl ScriptedProtocol {
    fn new(responses: Vec<Value>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(responses.into_iter().collect()),
            probe_reply: "Sideband answer: edited hello.txt".to_owned(),
            requests: Mutex::new(Vec::new()),
            slow_gate: None,
        })
    }

    fn with_slow_first_turn(responses: Vec<Value>) -> (Arc<Self>, Arc<Notify>, Arc<Notify>) {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let proto = Arc::new(Self {
            queue: Mutex::new(responses.into_iter().collect()),
            probe_reply: "Sideband ok".to_owned(),
            requests: Mutex::new(Vec::new()),
            slow_gate: Some((Arc::clone(&started), Arc::clone(&release))),
        });
        (proto, started, release)
    }
}

#[async_trait]
impl Protocol for ScriptedProtocol {
    async fn stream(&self, request: Value) -> solaris_agent::Result<ModelStream> {
        let serialized = request.to_string();
        // Intercept automatic background sideband probes (session title, child title, recap)
        // before recording main requests or consuming scripted queue items.
        if serialized.contains("generating the session title") {
            let txt = r#"{"session_title":"Scripted session title"}"#;
            return Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                Ok(json!({
                    "type": "result",
                    "text": txt,
                    "stop": "stop",
                    "usage": {"input": 0, "output": 0}
                })),
            ])));
        }
        if serialized.contains("Summarize the delegated coding task below") {
            let txt = r#"{"task_title":"Scripted child task"}"#;
            return Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                Ok(json!({
                    "type": "result",
                    "text": txt,
                    "stop": "stop",
                    "usage": {"input": 0, "output": 0}
                })),
            ])));
        }
        if serialized.contains("Write ONE sentence recap body") {
            let txt = "We completed the scripted test turns.";
            return Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                Ok(json!({
                    "type": "result",
                    "text": txt,
                    "stop": "stop",
                    "usage": {"input": 0, "output": 0}
                })),
            ])));
        }

        let idx = {
            let mut reqs = self.requests.lock().unwrap();
            let i = reqs.len();
            reqs.push(request.clone());
            i
        };

        // Detect `/btw` sideband probe so it doesn't consume main-turn scripted queue items.
        if serialized.contains("(/btw)") {
            let txt = self.probe_reply.clone();
            return Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                Ok(json!({
                    "type": "result",
                    "text": self.probe_reply,
                    "stop": "stop",
                    "usage": {"input": 12, "output": 6}
                })),
            ])));
        }

        if idx == 0
            && let Some((ref started, ref release)) = self.slow_gate
        {
            started.notify_waiters();
            release.notified().await;
        }

        let mut ev = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| json!({"text": "done", "stop": "stop"}));
        if let Value::Array(frames) = ev {
            return Ok(Box::pin(futures::stream::iter(frames.into_iter().map(Ok))));
        }
        if ev.get("type").is_none() {
            ev["type"] = json!("result");
        }
        if ev.get("usage").is_none() {
            ev["usage"] = json!({"input": 20, "output": 10});
        }

        let mut stream_items = Vec::new();
        if let Some(thinking) = ev.get("thinking").and_then(Value::as_str)
            && !thinking.is_empty()
        {
            stream_items.push(Ok(json!({
                "type": "delta",
                "kind": "reasoning",
                "text": thinking,
            })));
        }
        if let Some(txt) = ev.get("text").and_then(Value::as_str)
            && !txt.is_empty()
        {
            stream_items.push(Ok(json!({
                "type": "delta",
                "kind": "text",
                "text": txt,
            })));
        }
        stream_items.push(Ok(ev));
        Ok(Box::pin(futures::stream::iter(stream_items)))
    }
}

fn test_runtime_config() -> RuntimeConfig {
    let mut models = IndexMap::new();
    models.insert(
        "openai/gpt-5".to_owned(),
        ResolvedModelEntry {
            key: "openai/gpt-5".to_owned(),
            provider_id: "openai".to_owned(),
            wire_model: "gpt-5".to_owned(),
            display_name: "GPT-5".to_owned(),
            protocol: ProviderProtocol::OpenaiResponses,
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key: Some("sk-test-openai".to_owned()),
            env_key: None,
            extra_headers: IndexMap::new(),
            context_window: 200_000,
            max_output_tokens: 16_384,
            supports_images: true,
            reasoning_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
        },
    );
    models.insert(
        "anthropic/claude-sonnet".to_owned(),
        ResolvedModelEntry {
            key: "anthropic/claude-sonnet".to_owned(),
            provider_id: "anthropic".to_owned(),
            wire_model: "claude-sonnet-4-5".to_owned(),
            display_name: "Claude Sonnet".to_owned(),
            protocol: ProviderProtocol::AnthropicMessages,
            base_url: "https://api.anthropic.com".to_owned(),
            api_key: Some("sk-ant-test".to_owned()),
            env_key: None,
            extra_headers: IndexMap::new(),
            context_window: 200_000,
            max_output_tokens: 8_192,
            supports_images: true,
            reasoning_efforts: vec![ReasoningEffort::Medium, ReasoningEffort::High],
        },
    );

    RuntimeConfig {
        default_model: Some("openai/gpt-5".to_owned()),
        subagent_model: Some("openai/gpt-5".to_owned()),
        classifier_model: Some("openai/gpt-5".to_owned()),
        models,
        permission_mode: PermissionMode::Ask,
        ..RuntimeConfig::default()
    }
}

#[tokio::test]
async fn e2e_watch_reconnect_preserves_streamed_text_and_terminal_order() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    // Exceed Grow's configured 8 MiB watch queue byte cap (`GROW_WATCH_MAX_QUEUE_BYTES`
    // in controller.rs) so a single over-budget frame trips `slow-observer` reconnect.
    let overflow = "x".repeat(8 * 1024 * 1024 + 1);
    let pieces = (0..200).map(|i| format!("第{i}帧")).collect::<Vec<_>>();
    let expected = pieces.concat();
    let mut frames = Vec::new();
    for kind in ["reasoning", "text"] {
        frames.extend(
            pieces
                .iter()
                .map(|p| json!({"type": "delta", "kind": kind, "text": p})),
        );
    }
    frames.push(json!({"type": "result", "text": expected, "stop": "stop"}));
    let proto = ScriptedProtocol::new(vec![
        json!([
            {"type": "delta", "kind": "text", "text": overflow},
            {"type": "result", "text": "first turn complete", "stop": "stop"}
        ]),
        Value::Array(frames),
    ]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto),
    );
    let session = ctrl.new_session(NewSessionParams::default()).await.unwrap();
    let mut rx = ctrl.subscribe();
    ctrl.submit_prompt(vec![ContentPart::text("First turn")], false)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let RuntimeEvent::Snapshot(snapshot) = rx.recv().await.unwrap().event {
                assert_eq!(snapshot.session_id, session.session_id);
                break;
            }
        }
    })
    .await
    .expect("over-budget watch frame must trigger a fresh Grow snapshot");
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Second turn")], false)
        .await
        .unwrap();
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut chunks = 0;
    let mut second_turn = None;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await.unwrap().event {
                RuntimeEvent::TurnStarted { turn_id, .. } => second_turn = Some(turn_id),
                RuntimeEvent::ReasoningDelta { delta, .. } => {
                    assert!(text.is_empty(), "reasoning must precede the answer");
                    reasoning.push_str(&delta);
                    chunks += 1;
                }
                RuntimeEvent::TextDelta { delta, .. } => {
                    text.push_str(&delta);
                    chunks += 1;
                }
                RuntimeEvent::TurnCompleted { turn_id, .. }
                    if second_turn.as_ref() == Some(&turn_id) =>
                {
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("second turn must complete on the reconnected watch");
    assert_eq!(reasoning, expected);
    assert_eq!(text, expected);
    assert!(chunks < pieces.len() * 2, "queued chunks should coalesce");
    ctrl.shutdown().await;
}

#[tokio::test]
async fn e2e_tool_approval_diff_preview_btw_behavior_fork_rewind_and_lock() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir_in(workspace.path()).unwrap();
    let target_file = workspace.path().join("hello.txt");
    std::fs::write(&target_file, "line1\nline2\n").unwrap();

    let edit_args = serde_json::to_string(&json!({
        "file_path": target_file.to_string_lossy(),
        "old_string": "line2",
        "new_string": "line2_edited",
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        json!({
            "thinking": "Need to update hello.txt via search_replace.",
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_edit_1",
                "name": "search_replace",
                "arguments": edit_args,
            }],
        }),
        json!({
            "thinking": "Edit succeeded.",
            "text": "Updated hello.txt cleanly.",
            "stop": "stop",
        }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();

    let snap = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-alpha".to_owned()),
            permission_mode: Some(PermissionMode::Ask),
            ..Default::default()
        })
        .await
        .expect("new_session succeeds");
    assert_eq!(snap.session_id, "sess-alpha");
    let initial_point_id = snap
        .safe_points
        .first()
        .expect("initial safe point exists")
        .point_id
        .clone();

    // 1. Multi-terminal VolumeLock contention: a second controller cannot load an open session!
    let rival_ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let lock_err = rival_ctrl
        .load_session("sess-alpha")
        .await
        .expect_err("concurrent load_session must fail with VolumeLocked");
    let storage_err = lock_err
        .downcast_ref::<StorageError>()
        .expect("StorageError downcast");
    assert!(matches!(storage_err, StorageError::VolumeLocked(_)));

    // 2. Submit user prompt -> expect ToolApproval interaction with Unified Diff preview!
    ctrl.submit_prompt(vec![ContentPart::text("Please update line2 in hello.txt")], false)
        .await
        .expect("submit_prompt succeeds");

    let mut approval_id = None;
    let mut saw_diff = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            && let RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                interaction_id,
                tool_name,
                diff_preview,
                ..
            }) = env.event
        {
            assert_eq!(env.session_id.as_deref(), Some("sess-alpha"));
            assert_eq!(tool_name, "search_replace");
            let diff = diff_preview.unwrap_or_default();
            assert!(diff.contains("-line2") && diff.contains("+line2_edited"), "diff: {diff}");
            saw_diff = true;
            approval_id = Some(interaction_id);
            break;
        }
    }
    assert!(saw_diff, "must receive ToolApproval with diff preview");
    // Before approval, file on disk is still untouched!
    assert_eq!(std::fs::read_to_string(&target_file).unwrap(), "line1\nline2\n");

    // 3. Approve interaction -> tool mutates disk and turn completes with streamed deltas!
    ctrl.resolve_interaction(
        approval_id.as_deref().unwrap(),
        InteractionResolution::ToolApproval {
            approved: true,
            remember_rule: None,
            switch_mode: None,
            feedback: None,
        },
    )
    .await
    .expect("resolve_interaction succeeds");

    let mut saw_edit_running = false;
    let mut saw_reasoning = false;
    let mut saw_text = false;
    let mut saw_completed = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
            match env.event {
                RuntimeEvent::ToolCallState {
                    call_id,
                    status: ToolCallLifecycle::Running,
                    ..
                } if call_id == "call_edit_1" => saw_edit_running = true,
                RuntimeEvent::ReasoningDelta { delta, .. } if delta.contains("Edit succeeded") => {
                    saw_reasoning = true;
                }
                RuntimeEvent::TextDelta { delta, .. } if delta.contains("Updated hello.txt") => {
                    saw_text = true;
                }
                RuntimeEvent::TurnCompleted { .. } => {
                    saw_completed = true;
                    break;
                }
                _ => {}
            }
        }
    }
    ctrl.wait_until_idle(Some(Duration::from_secs(5))).await.unwrap();
    assert!(saw_edit_running, "approved edit must enter the running state");
    assert!(
        saw_reasoning && saw_text && saw_completed,
        "saw_reasoning={saw_reasoning} saw_text={saw_text} saw_completed={saw_completed}"
    );
    assert_eq!(
        std::fs::read_to_string(&target_file).unwrap(),
        "line1\nline2_edited\n"
    );

    // 4. `/btw` sideband probe answers without polluting committed main conversation history!
    let msg_count_before_btw = ctrl.snapshot().await.unwrap().history.total_messages;
    let btw_answer = ctrl.ask_btw("What file did we edit?").await.unwrap();
    assert_eq!(btw_answer, "Sideband answer: edited hello.txt");
    assert_eq!(
        ctrl.snapshot().await.unwrap().history.total_messages,
        msg_count_before_btw,
        "/btw must not append messages to main timeline"
    );

    // 5. Switch Behavior (`Normal` -> `Plan` -> `Normal`) and switch Model (`anthropic/claude-sonnet`).
    ctrl.switch_behavior(BehaviorId::Plan).await.unwrap();
    assert_eq!(ctrl.snapshot().await.unwrap().behavior, BehaviorId::Plan);
    ctrl.switch_model("anthropic/claude-sonnet", Some(ReasoningEffort::High))
        .await
        .unwrap();
    assert_eq!(
        ctrl.snapshot().await.unwrap().model_state.current_model_id.as_str(),
        "anthropic/claude-sonnet"
    );
    ctrl.switch_behavior(BehaviorId::Normal).await.unwrap();

    // 6. CoW `/fork` clones session volume into `sess-fork` preserving history AND keeping parent open!
    let fork_snap = ctrl
        .fork_session(None, Some("sess-fork"), false, None)
        .await
        .expect("fork_session succeeds");
    assert_eq!(fork_snap.session_id, "sess-fork");
    assert_eq!(fork_snap.history.total_messages, msg_count_before_btw);
    assert!(
        ctrl.open_session_ids().await.contains(&"sess-alpha".to_owned()),
        "in-place fork must keep parent session open in pool"
    );

    // 7. Re-focus `sess-alpha` and `/rewind` back to `initial_point_id` -> timeline reverts while workspace files stay untouched.
    let reopened = ctrl.load_session("sess-alpha").await.unwrap();
    assert_eq!(reopened.history.total_messages, msg_count_before_btw);
    let disk_before_rewind = std::fs::read_to_string(&target_file).unwrap();

    let rewound_snap = ctrl
        .rewind_session(&initial_point_id)
        .await
        .expect("rewind_session succeeds");
    assert_eq!(rewound_snap.history.total_messages, 0, "timeline rewound to start");
    assert_eq!(
        std::fs::read_to_string(&target_file).unwrap(),
        disk_before_rewind,
        "workspace file remains untouched across conversation timeline rewind"
    );

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_draft_queue_idle_drain_and_trajectory_viewer() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let (proto, turn1_started, release_turn1) = ScriptedProtocol::with_slow_first_turn(vec![
        json!({"text": "Turn 1 reply", "stop": "stop"}),
        json!({"text": "Turn 2 reply from queued draft", "stop": "stop"}),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto),
    );
    let mut rx = ctrl.subscribe();

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-queue".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    // Start Turn 1 (blocks on `release_turn1`).
    ctrl.submit_prompt(vec![ContentPart::text("First prompt")], false)
        .await
        .unwrap();
    turn1_started.notified().await;

    // Submit a second prompt while Turn 1 is active (`force_steer = false`) -> lands in DraftQueue!
    ctrl.submit_prompt(vec![ContentPart::text("Queued follow-up")], false)
        .await
        .unwrap();
    assert_eq!(ctrl.snapshot().await.unwrap().draft_queue.len(), 1);

    // Release Turn 1 -> WatchStream sees `idle`, automatically pops & submits `"Queued follow-up"`!
    release_turn1.notify_waiters();

    let mut completed_turns = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && completed_turns < 2 {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(250), rx.recv()).await
            && matches!(env.event, RuntimeEvent::TurnCompleted { .. })
        {
            completed_turns += 1;
        }
    }
    ctrl.wait_until_idle(Some(Duration::from_secs(5))).await.unwrap();
    assert_eq!(completed_turns, 2);
    assert!(ctrl.snapshot().await.unwrap().draft_queue.is_empty());

    // Start local `/trajectory` viewer and verify `/api/records` returns Solaris journal records!
    let url = ctrl.start_trajectory_viewer().await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let api_json: Value = client
        .get(format!("{url}/api/records"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(api_json["sessionId"], "sess-queue");
    assert!(api_json["count"].as_u64().unwrap_or(0) > 0);

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_per_session_dir_concurrent_sessions_historical_fork_and_atomic_delete() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let proto_a = ScriptedProtocol::new(vec![
        json!({"text": "Alpha turn 1", "stop": "stop"}),
        json!({"text": "Alpha turn 2", "stop": "stop"}),
    ]);
    let proto_b = ScriptedProtocol::new(vec![json!({"text": "Beta turn 1", "stop": "stop"})]);

    let ctrl_a = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto_a),
    );
    let ctrl_b = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto_b),
    );

    // 1. Two independent controllers open two distinct sessions under the SAME `$GROW_HOME`
    // concurrently via Solaris `StorageLockScope::Session` without lock contention.
    ctrl_a
        .new_session(NewSessionParams {
            session_id: Some("sess-concurrent-a".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .expect("sess-a opens");
    ctrl_b
        .new_session(NewSessionParams {
            session_id: Some("sess-concurrent-b".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .expect("sess-b opens concurrently without contention");

    // Verify GrowPaths PerSessionDir engine-pure layout (`state/sessions/<sid>/journal.jsonl` + `.lock`,
    // without legacy `grow-session.json` / `meta.json` sidecars).
    let dir_a = grow_home
        .path()
        .join("state")
        .join("sessions")
        .join("sess-concurrent-a");
    assert!(dir_a.join("journal.jsonl").is_file());
    assert!(dir_a.join(".lock").exists());
    assert!(!dir_a.join("grow-session.json").exists());
    assert!(!dir_a.join("meta.json").exists());
    assert!(!dir_a.join("sessions/main.jsonl").exists());

    // Run Turn 1 on A and Turn 1 on B concurrently.
    ctrl_a
        .submit_prompt(vec![ContentPart::text("Hello A1")], false)
        .await
        .unwrap();
    ctrl_b
        .submit_prompt(vec![ContentPart::text("Hello B1")], false)
        .await
        .unwrap();
    ctrl_a
        .wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();
    ctrl_b
        .wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let snap_a_after_t1 = ctrl_a.snapshot().await.unwrap();
    let point_after_t1 = snap_a_after_t1
        .safe_points
        .last()
        .expect("safe point after turn 1")
        .point_id
        .clone();
    let msg_count_t1 = snap_a_after_t1.history.total_messages;

    // Advance A to Turn 2 while still holding its session lock.
    ctrl_a
        .submit_prompt(vec![ContentPart::text("Hello A2")], false)
        .await
        .unwrap();
    ctrl_a
        .wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();
    assert!(ctrl_a.snapshot().await.unwrap().history.total_messages > msg_count_t1);

    // 2. Historical `fork_session_at_point` from `ctrl_b` forks A at `point_after_t1`
    // EVEN WHILE `ctrl_a` still owns the live `.lock` on `sess-concurrent-a`!
    let hist_fork = ctrl_b
        .fork_session_at_point(
            Some("sess-concurrent-a"),
            Some(&point_after_t1),
            Some("sess-hist-fork"),
            false,
            None,
        )
        .await
        .expect("cross-controller historical fork succeeds while source is live");
    assert_eq!(hist_fork.session_id, "sess-hist-fork");
    assert_eq!(hist_fork.history.total_messages, msg_count_t1);

    // 3. Deleting an actively locked session fails with `StorageError::VolumeLocked`.
    let del_err = ctrl_b
        .delete_session("sess-concurrent-a")
        .await
        .expect_err("cannot delete live locked session");
    assert!(matches!(del_err, StorageError::VolumeLocked(_)));

    // Closing A releases `.lock`, allowing Solaris `delete_session` to atomically remove it.
    ctrl_a.shutdown().await;
    ctrl_b
        .delete_session("sess-concurrent-a")
        .await
        .expect("delete succeeds after owner closes");
    assert!(!dir_a.exists());

    ctrl_b.shutdown().await;
}

#[tokio::test]
async fn e2e_task_board_streaming_stop_hook_completion_gate_and_spawn_metadata() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    // Configure a real user-level `stop` hook under `$GROW_HOME/hooks/stop.json` that blocks the
    // first settle attempt (`stopHookActive: false`) and allows settling on the second attempt
    // (`stopHookActive: true`).
    let hooks_dir = grow_home.path().join("hooks");
    std::fs::create_dir_all(&hooks_dir).unwrap();
    let hook_cmd = r#"python3 -c 'import json,sys; d=json.load(sys.stdin); print(json.dumps({"decision":"block","reason":"Run final check before finishing"}) if not d.get("stopHookActive") else "{}")'"#;
    std::fs::write(
        hooks_dir.join("stop.json"),
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "stop": [{
                    "hooks": [{
                        "type": "command",
                        "command": hook_cmd
                    }]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let tb_in_progress = serde_json::to_string(&json!({
        "action": "update",
        "items": [
            {"id": "t1", "title": "Inspect parser", "status": "in_progress"},
            {"id": "t2", "title": "Verify output", "status": "pending"}
        ]
    }))
    .unwrap();
    let tb_done = serde_json::to_string(&json!({
        "action": "update",
        "items": [
            {"id": "t1", "title": "Inspect parser", "status": "done"},
            {"id": "t2", "title": "Verify output", "status": "done"}
        ]
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        // Step 1: update Solaris native Lane-1 `task_board` to in_progress
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_tb_1",
                "name": "task_board",
                "arguments": tb_in_progress,
            }],
        }),
        // Step 2: mark task_board done
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_tb_2",
                "name": "task_board",
                "arguments": tb_done,
            }],
        }),
        // Step 3: first reply attempt -> intercepted by Stop hook inside CompletionGate (no TurnCompleted!)
        json!({
            "text": "Premature finish",
            "stop": "stop",
        }),
        // Step 4: bounce continuation reply -> Stop hook sees stop_hook_active=true -> settles!
        json!({
            "text": "Verified and finished",
            "stop": "stop",
        }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-gate-tb".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Do the work")], false)
        .await
        .unwrap();

    let mut saw_headline = false;
    let mut turn_completed_count = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
            match env.event {
                RuntimeEvent::TaskBoardUpdated {
                    conversation_id,
                    active_headline,
                    ..
                } if conversation_id == "main"
                    && active_headline.as_deref() == Some("Inspect parser") =>
                {
                    saw_headline = true;
                }
                RuntimeEvent::TurnCompleted {
                    conversation_id, ..
                } if conversation_id == "main" => {
                    turn_completed_count += 1;
                    break;
                }
                _ => {}
            }
        }
    }
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    assert!(
        saw_headline,
        "WatchStream must emit TaskBoardUpdated with activeHeadline"
    );
    assert_eq!(
        turn_completed_count, 1,
        "Stop hook bounce must stay inside one turn without premature TurnCompleted"
    );

    let snap = ctrl.snapshot().await.unwrap();
    assert_eq!(snap.todos.len(), 2);
    let msgs = ctrl
        .read_all_messages(&snap.session_id, "main")
        .await
        .unwrap();
    assert!(
        msgs.iter()
            .any(|m| m.text.contains("Verified and finished")),
        "final settled answer must come from post-bounce step"
    );

    // Verify the 4th model request received the Stop hook's feedback inside the same turn.
    {
        let reqs = proto.requests.lock().unwrap();
        assert!(reqs.len() >= 4, "expected 4 model steps, got {}", reqs.len());
        assert!(
            reqs[3].to_string().contains("Run final check before finishing"),
            "bounced step must include Stop hook feedback"
        );
    }

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_agents_loading_prompt_composition_and_live_switch_agent() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    // Write project AGENTS.md and two custom project agents under `.grow/agents/`.
    std::fs::write(
        workspace.path().join("AGENTS.md"),
        "# Repo Rules\nAlways preserve REPO_AGENTS_MD_MARKER.\n",
    )
    .unwrap();

    let agents_dir = workspace.path().join(".grow").join("agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("pair-coder.md"),
        "---\nname: pair-coder\ndescription: Pair programming agent\npromptComposition: extend\nagentsMd: true\ntoolPreset: grow-build\n---\nPAIR_CODER_EXTEND_MARKER using ${{ tools.by_kind.read }}.\n",
    )
    .unwrap();
    std::fs::write(
        agents_dir.join("rust-reviewer.md"),
        "---\nname: rust-reviewer\ndescription: Full-prompt Rust reviewer\npromptComposition: full\nagentsMd: false\ntoolPreset: grow-build\ndisallowedTools:\n  - grep\n---\nRUST_REVIEWER_FULL_MARKER.\n",
    )
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        json!({"text": "Reply as pair-coder", "stop": "stop"}),
        json!({"text": "Reply as rust-reviewer", "stop": "stop"}),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();

    // 1. Start session with `--agent pair-coder` (`promptComposition: extend`, `agentsMd: true`).
    let snap = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-agents".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            agent_override: Some("pair-coder".to_owned()),
            ..Default::default()
        })
        .await
        .expect("new_session with custom agent succeeds");
    assert_eq!(snap.agent_name, "pair-coder");

    ctrl.submit_prompt(vec![ContentPart::text("First turn")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let extract_system_prompt = |req: &Value| -> String {
        req.pointer("/payload/messages")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("system"))
            .filter_map(|m| m.get("content").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")
    };

    // Inspect the exact system prompt delivered to the model on Turn 1.
    {
        let reqs = proto.requests.lock().unwrap();
        let sys1 = extract_system_prompt(&reqs[0]);
        assert!(
            sys1.contains("PAIR_CODER_EXTEND_MARKER using read_file"),
            "extend agent body + template rendering missing from system prompt: {sys1}"
        );
        assert!(
            sys1.contains("Use `read_file` for file reading"),
            "PromptComposition::Extend must include STANDARD_PROMPT"
        );
        assert!(
            sys1.contains("REPO_AGENTS_MD_MARKER"),
            "agentsMd: true must include repository AGENTS.md"
        );
    }

    // 2. Reject selecting a `subagentOnly` built-in (`explore`) as the primary agent.
    let sub_err = ctrl
        .switch_agent("explore")
        .await
        .expect_err("subagentOnly agent must not be selectable as primary");
    assert!(sub_err.to_string().contains("subagentOnly"));

    // 3. Switch live to `rust-reviewer` (`promptComposition: full`, `agentsMd: false`, `disallowedTools: [grep]`).
    let switched = ctrl
        .switch_agent("rust-reviewer")
        .await
        .expect("switch_agent succeeds");
    assert_eq!(switched, "rust-reviewer");
    assert_eq!(ctrl.snapshot().await.unwrap().agent_name, "rust-reviewer");

    let mut saw_agent_changed = false;
    while let Ok(env) = rx.try_recv() {
        if matches!(
            env.event,
            RuntimeEvent::AgentChanged { ref agent_name, .. } if agent_name == "rust-reviewer"
        ) {
            saw_agent_changed = true;
        }
    }
    assert!(saw_agent_changed, "must emit RuntimeEvent::AgentChanged");

    ctrl.submit_prompt(vec![ContentPart::text("Second turn")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    // Inspect Turn 2 request: full prompt omits STANDARD_PROMPT & AGENTS.md, and narrows out `grep`.
    {
        let reqs = proto.requests.lock().unwrap();
        assert!(reqs.len() >= 2);
        let sys2 = extract_system_prompt(&reqs[1]);
        assert!(sys2.contains("RUST_REVIEWER_FULL_MARKER"));
        assert!(
            !sys2.contains("Use `read_file` for file reading"),
            "PromptComposition::Full must omit STANDARD_PROMPT"
        );
        assert!(
            !sys2.contains("REPO_AGENTS_MD_MARKER"),
            "agentsMd: false must omit AGENTS.md"
        );
        let tool_names: Vec<&str> = reqs[1]
            .pointer("/payload/tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .collect();
        assert!(
            !tool_names.contains(&"grep"),
            "disallowedTools must remove grep from Turn 2 tool declarations: {tool_names:?}"
        );
    }

    // 4. Close and reload session: persisted `agent_name` restores `"rust-reviewer"`.
    ctrl.close_active_session("test_reload").await;
    let reloaded = ctrl.load_session("sess-agents").await.unwrap();
    assert_eq!(reloaded.agent_name, "rust-reviewer");

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_subagent_spawn_metadata_and_custom_subagent_profile() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let agents_dir = workspace.path().join(".grow").join("agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("audit-helper.md"),
        "---\nname: audit-helper\ndescription: Custom security audit subagent\nsubagentOnly: true\npromptComposition: extend\ntoolPreset: grow-build\n---\nCUSTOM_AUDIT_SUBAGENT_MARKER.\n",
    )
    .unwrap();

    let spawn_args = serde_json::to_string(&json!({
        "profileId": "audit-helper",
        "conversationId": "child-audit",
        "prompt": "Audit this repository"
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        // Root step 1: spawn custom `.grow/agents/audit-helper.md` subagent
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_spawn_1",
                "name": "conversation_spawn",
                "arguments": spawn_args,
            }],
        }),
        // Child or root follow-up replies (order can interleave; both return stop)
        json!({"text": "Subagent audit complete", "stop": "stop"}),
        json!({"text": "Root finished delegating", "stop": "stop"}),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-subagent-meta".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Delegate audit")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let snap = ctrl.snapshot().await.unwrap();
    let child = snap
        .subagents
        .iter()
        .find(|s| s.conversation_id == "child-audit")
        .expect("spawned custom subagent must appear in snapshot.subagents");
    assert_eq!(child.profile_id, "audit-helper");
    assert_eq!(
        child.worktree_path.as_deref(),
        Some(workspace.path().to_string_lossy().as_ref()),
        "resolve_spawn_metadata must populate child conversation metadata cwd"
    );

    // Verify the child conversation actually received the custom `.grow/agents/audit-helper.md` system prompt!
    {
        let reqs = proto.requests.lock().unwrap();
        let child_request = reqs.iter().find(|req| {
            req.pointer("/payload/messages")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|m| {
                    m.get("role").and_then(Value::as_str) == Some("system")
                        && m.get("content")
                            .and_then(Value::as_str)
                            .is_some_and(|c| c.contains("CUSTOM_AUDIT_SUBAGENT_MARKER"))
                })
        });
        let child_request = child_request.expect("custom subagent must receive its authored prompt");
        assert!(
            child_request["payload"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| tool["name"] != "get_goal")
        );
    }

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_failed_goal_calls_report_their_own_execution_errors() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let proto = ScriptedProtocol::new(vec![
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [
                {"id": "empty", "name": "create_goal",
                 "arguments": json!({"objective": " "}).to_string()},
                {"id": "budget", "name": "create_goal",
                 "arguments": json!({"objective": "Demo", "token_budget": -1}).to_string()}
            ]
        }),
        json!({"text": "Done", "stop": "stop"}),
    ]);
    let ctrl = RuntimeController::new(
        workspace.path().to_owned(),
        Some(home.path().to_owned()),
        test_runtime_config(),
        Some(proto),
    );
    let mut rx = ctrl.subscribe();
    let session = ctrl.new_session(NewSessionParams::default()).await.unwrap();
    ctrl.submit_prompt(vec![ContentPart::text("Check invalid goals")], false)
        .await
        .unwrap();
    let errors = tokio::time::timeout(Duration::from_secs(10), async {
        let mut errors = std::collections::BTreeMap::new();
        loop {
            let event = rx.recv().await.unwrap().event;
            match event {
                RuntimeEvent::ToolCallState {
                    call_id,
                    status: ToolCallLifecycle::Failed,
                    is_error: true,
                    output_text,
                    ..
                } => {
                    errors.insert(call_id, output_text.unwrap());
                }
                RuntimeEvent::TurnCompleted { .. } => break errors,
                RuntimeEvent::TurnFailed { .. } => panic!("{event:?}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(errors["empty"], "Goal objective must not be empty.");
    assert_eq!(errors["budget"], "Goal token_budget must be positive.");
    let sid = &session.session_id;
    let query = grow_runtime::HistoryPageQuery::Latest { limit: 10 };
    let page = ctrl
        .read_messages_page(sid, "main", query, None)
        .await
        .unwrap();
    let all = ctrl.read_all_messages(sid, "main").await.unwrap();
    for messages in [&page.messages, &all] {
        let calls = messages
            .iter()
            .flat_map(|m| &m.tool_calls)
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 2);
        for call in calls {
            assert!(call.is_error);
            let receipt: Value =
                serde_json::from_str(call.result_text.as_deref().unwrap()).unwrap();
            assert_eq!(receipt["error"]["code"], "tool-execution-failed");
            assert_eq!(receipt["error"]["message"], errors[&call.call_id]);
        }
    }
    ctrl.shutdown().await;
}

#[tokio::test]
async fn e2e_goal_tools_drive_completion_gate_and_settle() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let create_args = serde_json::to_string(&json!({
        "objective": "Ship verified end-to-end goal",
        "token_budget": 50000
    }))
    .unwrap();
    let update_args = serde_json::to_string(&json!({
        "status": "complete",
        "completion_report": "Verified all criteria with automated tests."
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        // Step 1: create_goal
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_goal_create",
                "name": "create_goal",
                "arguments": create_args,
            }],
        }),
        // Step 2: get_goal
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_goal_get",
                "name": "get_goal",
                "arguments": "{}",
            }],
        }),
        // Step 3: attempt premature stop -> bounced by Solaris CompletionGate `"goal"` preset!
        json!({
            "text": "I think I am done without completing the goal.",
            "stop": "stop",
        }),
        // Step 4 (post-bounce): mark goal complete via update_goal
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_goal_update",
                "name": "update_goal",
                "arguments": update_args,
            }],
        }),
        // Step 5: final reply settles cleanly
        json!({
            "text": "Goal completed cleanly.",
            "stop": "stop",
        }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-goal-tools".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Start a goal and complete it")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    let snap = ctrl.snapshot().await.unwrap();
    let goal = snap.goal.expect("goal must be persisted in snapshot");
    assert_eq!(goal.objective, "Ship verified end-to-end goal");
    assert_eq!(goal.status, GoalStatus::Completed);
    assert_eq!(
        goal.summary.as_deref(),
        Some("Verified all criteria with automated tests.")
    );

    // Verify all 5 model steps happened (proving Step 3 was bounced by Solaris CompletionGate `"goal"`).
    {
        let reqs = proto.requests.lock().unwrap();
        assert!(
            reqs.len() >= 5,
            "expected >=5 model calls (create, get, premature-stop bounce, update, settle); got {}",
            reqs.len()
        );
        let offers = |step: usize, name: &str| {
            reqs[step]["payload"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == name)
        };
        assert!(offers(0, "create_goal"));
        assert!(!offers(0, "get_goal"));
        assert!(offers(1, "get_goal"));
        assert!(offers(4, "get_goal"));
        let step3_payload = reqs[2].to_string();
        assert!(
            step3_payload.contains("Ship verified end-to-end goal"),
            "get_goal output must be fed back to the model"
        );
    }

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_plan_control_approval_gate_unlocks_writes() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let target_file = workspace.path().join("plan_out.txt");

    let plan_md = "# Implementation Plan\n\n1. Write `plan_out.txt` with verified output.";
    let submit_args = serde_json::to_string(&json!({
        "action": "submit",
        "plan": plan_md,
    }))
    .unwrap();
    let write_args = serde_json::to_string(&json!({
        "file_path": target_file.to_string_lossy(),
        "content": "WRITTEN_AFTER_PLAN_APPROVAL\n",
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        // Step 1 (in Plan mode): submit plan via plan_control
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_plan_submit",
                "name": "plan_control",
                "arguments": submit_args,
            }],
        }),
        // Step 2 (after PlanApproval approved -> write tools unlocked via immediate steer!): write file
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_write_after_plan",
                "name": "write",
                "arguments": write_args,
            }],
        }),
        json!({
            "text": "Plan executed and plan_out.txt created.",
            "stop": "stop",
        }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-plan-gate".to_owned()),
        behavior: Some(BehaviorId::Plan),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Plan and write plan_out.txt")], false)
        .await
        .unwrap();

    // Wait for `InteractionPrompt::PlanApproval` triggered by `plan_control(submit)`.
    let mut plan_iid = None;
    let mut received_plan_md = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            && let RuntimeEvent::InteractionRequested(InteractionPrompt::PlanApproval {
                interaction_id,
                plan_markdown,
                is_amendment,
                ..
            }) = env.event
        {
            assert!(!is_amendment);
            plan_iid = Some(interaction_id);
            received_plan_md = plan_markdown;
            break;
        }
    }
    let iid = plan_iid.expect("plan_control(submit) must emit InteractionPrompt::PlanApproval");
    assert_eq!(received_plan_md, plan_md);

    let pending_plan = ctrl
        .retained_plan_state()
        .await
        .expect("retained plan must be recorded before approval");
    assert_eq!(pending_plan.plan_content, plan_md);
    assert_eq!(pending_plan.approved, None);

    // Approve plan -> unlocks writes and allows step 2 (`write`) to execute cleanly.
    ctrl.resolve_interaction(
        &iid,
        InteractionResolution::PlanApproval {
            outcome: grow_runtime::PlanApprovalOutcome::Approved,
            feedback: None,
            submission_id: Some(pending_plan.submission_id),
            decision_id: Some("e2e-approve".to_owned()),
        },
    )
    .await
    .unwrap();

    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    let approved_plan = ctrl.retained_plan_state().await.unwrap();
    assert_eq!(approved_plan.approved, Some(true));
    assert_eq!(
        std::fs::read_to_string(&target_file).expect("plan_out.txt must be written after approval"),
        "WRITTEN_AFTER_PLAN_APPROVAL\n"
    );

    // Verify Turn 1 (Plan mode before approval) excluded `write`, while Step 2 unlocked `write`.
    {
        let reqs = proto.requests.lock().unwrap();
        let step1_tools: Vec<&str> = reqs[0]
            .pointer("/payload/tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .collect();
        assert!(!step1_tools.contains(&"write"), "Plan mode must exclude write: {step1_tools:?}");
        assert!(step1_tools.contains(&"plan_control"), "Plan mode must include plan_control");
    }

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_scheduler_loop_create_list_delete_and_local_shell_cmd() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let create_args = serde_json::to_string(&json!({
        "interval": "5m",
        "prompt": "Check CI status",
        "durable": false,
        "fire_immediately": false
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_sched_create",
                "name": "scheduler_create",
                "arguments": create_args,
            }],
        }),
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_sched_list",
                "name": "scheduler_list",
                "arguments": "{}",
            }],
        }),
        json!({
            "text": "Scheduled task created and verified.",
            "stop": "stop",
        }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-sched-local".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Create a 5m loop")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    // Give notification pump a moment to update live scheduled_tasks snapshot.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let snap = ctrl.snapshot().await.unwrap();
    assert_eq!(
        snap.scheduled_tasks.len(),
        1,
        "scheduler_create must register scheduled task in snapshot: {:?}",
        snap.scheduled_tasks
    );
    let task_id = snap.scheduled_tasks[0].id.clone();

    // Delete via RuntimeController::delete_scheduled_task (backed by SchedulerActor + durable ack).
    let deleted = ctrl.delete_scheduled_task(&task_id).await.unwrap();
    assert!(deleted, "delete_scheduled_task must delete existing task");
    let snap_after = ctrl.snapshot().await.unwrap();
    assert!(
        snap_after.scheduled_tasks.is_empty(),
        "deleted task must be removed from snapshot"
    );

    // Local `! <cmd>` execution must run directly in cwd without calling the LLM!
    let llm_calls_before = proto.requests.lock().unwrap().len();
    let local_out = ctrl
        .execute_local_bash_turn("echo LOCAL_BANG_CMD_OK_42")
        .await
        .unwrap();
    assert_eq!(local_out.exit_code, Some(0));
    assert!(
        local_out.combined_output.contains("LOCAL_BANG_CMD_OK_42"),
        "local bash output mismatch: {}",
        local_out.combined_output
    );
    assert_eq!(
        proto.requests.lock().unwrap().len(),
        llm_calls_before,
        "local `! <cmd>` must NEVER invoke the LLM"
    );

    ctrl.shutdown().await;
}

#[tokio::test]
async fn discovery_ranks_skills_before_limiting_without_loading_bodies() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    // Exceed the host's 4096-token inline budget. Every description also matches the last ID.
    let description = format!("z-notes {}", "Detailed guidance. ".repeat(24));
    for id in (0..32)
        .map(|i| format!("a-{i}"))
        .chain(["z-notes".to_owned()])
    {
        let dir = workspace.path().join(".grow/skills").join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {id}\ndescription: {description}\n---\nSKILL_BODY_MARKER"),
        )
        .unwrap();
    }
    let proto = ScriptedProtocol::new(vec![
        json!({"text":"", "stop":"tools", "toolCalls":[{
            "id":"find-skill", "name":"search_skills",
            "arguments":json!({"query":"z-notes", "limit":1}).to_string()
        }]}),
        json!({"text":"Found the skill", "stop":"stop"}),
    ]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();
    ctrl.new_session(NewSessionParams::default()).await.unwrap();
    ctrl.submit_prompt(vec![ContentPart::text("Find notes")], false)
        .await
        .unwrap();
    let receipt = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await.unwrap().event {
                RuntimeEvent::ToolCallState {
                    tool_name,
                    raw_output: Some(raw),
                    status: ToolCallLifecycle::Completed,
                    ..
                } if tool_name == "search_skills" => break raw,
                end @ (RuntimeEvent::TurnCompleted { .. } | RuntimeEvent::TurnFailed { .. }) => {
                    panic!("expected a skill search receipt before {end:?}")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        grow_runtime::events::skill_search_counts(&receipt),
        Some((1, 33))
    );
    assert_eq!(receipt["matches"][0]["id"], "z-notes");
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();
    {
        let requests = proto.requests.lock().unwrap();
        assert!(
            requests[0]["payload"]["messages"]
                .to_string()
                .contains("<available_skills mode=")
        );
        assert!(
            !requests[1]["payload"]["messages"]
                .to_string()
                .contains("SKILL_BODY_MARKER")
        );
    }
    ctrl.shutdown().await;
}

#[tokio::test]
async fn e2e_skills_knowledge_file_toolset_hashline_webfetch_and_headless_clamps() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    // Seed a workspace skill under `<workspace>/.grow/skills/rust-lint/SKILL.md`
    // along with a companion reference file linked via relative Markdown path.
    let skill_dir = workspace.path().join(".grow").join("skills").join("rust-lint");
    std::fs::create_dir_all(skill_dir.join("references")).unwrap();
    std::fs::write(skill_dir.join("references/rules.md"), "# Clippy Rules\n").unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: rust-lint\ndescription: Enforce strict clippy lints\n---\n\
         # Rust Lint Skill\n\nRUST_LINT_SKILL_SECRET_BODY\n\n\
         See [Rules](references/rules.md#clippy) and `${SKILL_DIR}/check.sh`.\n",
    )
    .unwrap();

    let load_skill_args = serde_json::to_string(&json!({
        "id": "rust-lint"
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_load_skill_1",
                "name": "load_skill",
                "arguments": load_skill_args,
            }],
        }),
        json!({
            "text": "Loaded rust-lint skill successfully.",
            "stop": "stop",
        }),
    ]);

    let mut cfg = test_runtime_config();
    cfg.file_toolset = FileToolsetMode::Hashline;
    cfg.web_fetch_enabled = true;

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        Some(proto.clone()),
    );

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-hashline-skills".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        cli_disallowed_tools: Some(vec!["bash".to_owned()]),
        extra_rules: Some("CLI_EXTRA_RULE_MARKER_99".to_owned()),
        max_turns: Some(8),
        is_non_interactive: true,
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Load rust-lint skill")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    {
        let reqs = proto.requests.lock().unwrap();
        assert!(reqs.len() >= 2, "expected 2 model calls (load_skill + final)");

        let tool_names: Vec<&str> = reqs[0]
            .pointer("/payload/tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .collect();
        assert!(
            tool_names.contains(&"hashline_read")
                && tool_names.contains(&"hashline_edit")
                && tool_names.contains(&"hashline_grep"),
            "FileToolsetMode::Hashline must register hashline_* tools: {tool_names:?}"
        );
        assert!(
            !tool_names.contains(&"read_file") && !tool_names.contains(&"search_replace"),
            "FileToolsetMode::Hashline must replace standard read_file/search_replace: {tool_names:?}"
        );
        assert!(
            tool_names.contains(&"web_fetch"),
            "web_fetch_enabled must register web_fetch tool: {tool_names:?}"
        );
        assert!(
            tool_names.contains(&"load_skill"),
            "Solaris ProfileOptions.knowledge must register native load_skill (search_skills is only added when SkillDisclosureMode::Auto exceeds the inline catalog budget): {tool_names:?}"
        );
        assert!(
            !tool_names.contains(&"bash") && !tool_names.contains(&"run_terminal_command"),
            "cli_disallowed_tools=['bash'] must strip shell tool: {tool_names:?}"
        );

        let req0_str = reqs[0].to_string();
        assert!(
            req0_str.contains("CLI_EXTRA_RULE_MARKER_99"),
            "extra_rules (--rules) must be injected into system prompt"
        );
        assert!(
            req0_str.contains("hashline_edit"),
            "TemplateRenderer must render hashline guidance into system prompt"
        );
        assert!(
            req0_str.contains("<skills>") && req0_str.contains("Base directory for this skill"),
            "mandatory-core <skills> guidance must be injected into system prompt"
        );

        // Step 2 (after Solaris native load_skill): extract decoded message strings from `/payload/messages`
        // (unwrapping nested JSON tool-result strings) so assertions are cross-OS (no JSON backslash
        // double-escaping) and verify contiguous absolute paths!
        fn collect_decoded_strings(v: &Value, out: &mut Vec<String>) {
            match v {
                Value::String(s) => {
                    out.push(s.clone());
                    if s.starts_with('{')
                        && let Ok(parsed) = serde_json::from_str::<Value>(s)
                    {
                        collect_decoded_strings(&parsed, out);
                    }
                }
                Value::Array(arr) => {
                    for item in arr {
                        collect_decoded_strings(item, out);
                    }
                }
                Value::Object(map) => {
                    for val in map.values() {
                        collect_decoded_strings(val, out);
                    }
                }
                _ => {}
            }
        }
        let canon_skill_dir = dunce::canonicalize(&skill_dir).unwrap();
        let mut decoded_parts = Vec::new();
        if let Some(payload_msgs) = reqs[1].pointer("/payload/messages") {
            collect_decoded_strings(payload_msgs, &mut decoded_parts);
        }
        let decoded_receipt = decoded_parts.join("\n");
        assert!(
            decoded_receipt.contains("RUST_LINT_SKILL_SECRET_BODY"),
            "Solaris native load_skill must inject materialized skill body into subsequent model request: {decoded_receipt}"
        );
        assert!(
            decoded_receipt.contains(&format!(
                "Base directory for this skill: {}",
                canon_skill_dir.display()
            )),
            "load_skill receipt must include the skill base directory header: {decoded_receipt}"
        );
        let expected_rules_link = {
            let joined = canon_skill_dir.join("references").join("rules.md");
            let raw = format!("{}#clippy", joined.display());
            let escaped = if raw.contains('\\') {
                raw.replace('\\', "\\\\")
            } else {
                raw.clone()
            };
            if raw.chars().any(char::is_whitespace) {
                format!("[Rules](<{escaped}>)")
            } else {
                format!("[Rules]({escaped})")
            }
        };
        assert!(
            decoded_receipt.contains(&expected_rules_link),
            "load_skill receipt must resolve relative Markdown links to contiguous absolute paths preserving #fragment: {decoded_receipt}"
        );
        assert!(
            decoded_receipt.contains(&format!("{}/check.sh", canon_skill_dir.display())),
            "load_skill receipt must expand ${{SKILL_DIR}} statically: {decoded_receipt}"
        );
        assert!(
            !decoded_receipt.contains("description: Enforce strict clippy lints"),
            "load_skill receipt must strip YAML frontmatter: {decoded_receipt}"
        );
    }

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_real_world_config_reserved_headers_table_efforts_and_mixed_backend_router() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let raw: toml::Value = toml::from_str(
        r#"
[models]
default = "router/gpt-main"

[provider.qwen]
api_backend = "messages"
[provider.qwen.options]
base_url = "https://example.com/apps/anthropic/v1"
api_key = "sk-qwen"
[provider.qwen.options.extra_headers]
x-api-key = "sk-qwen-dup"
Authorization = "Bearer should-strip"
X-Custom-Tenant = "acme"
[provider.qwen.models.qwen-max]
name = "Qwen Max"
context_window = 1048576
output_limit = 65536
reasoning_efforts = [
    { value = "high", label = "High" },
    { value = "max", label = "Max", default = true },
]

[provider.router]
api_backend = "responses"
[provider.router.options]
base_url = "https://router.example.com/v1"
api_key = "sk-router"
[provider.router.models.gpt-main]
name = "GPT Main"
context_window = 475000
reasoning_efforts = ["low", "high"]
[provider.router.models.claude-via-router]
name = "Claude Via Router"
api_backend = "messages"
context_window = 1000000
output_limit = 131072
reasoning_efforts = [{ value = "medium", label = "Medium" }, { value = "max", label = "Max" }]

[provider.localproxy]
api_backend = "responses"
[provider.localproxy.options]
base_url = "http://127.0.0.1:3425/v1"
[provider.localproxy.models.local-model]
name = "Local Proxy"
context_window = 128000
"#,
    )
    .unwrap();

    let cfg = RuntimeConfig::from_toml(raw, Some(workspace.path())).unwrap();
    let qwen = &cfg.models["qwen/qwen-max"];
    assert_eq!(qwen.max_output_tokens, 65536);
    assert_eq!(
        qwen.reasoning_efforts,
        vec![ReasoningEffort::High, ReasoningEffort::Max]
    );
    assert_eq!(
        cfg.models["router/claude-via-router"].protocol,
        ProviderProtocol::AnthropicMessages
    );
    assert_eq!(cfg.models["router/claude-via-router"].max_output_tokens, 131072);

    let proto = ScriptedProtocol::new(vec![
        json!({"text": "ok-1", "stop": "stop"}),
        json!({"text": "ok-2", "stop": "stop"}),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        Some(proto.clone()),
    );

    // Must not fail with Solaris `invalid-endpoint` despite `extra_headers.x-api-key`!
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-real-cfg".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .expect("create_agent_server must succeed with sanitized headers and mixed router models");

    // Switch to mixed-protocol model under `router` (`messages` inside a `responses` provider).
    ctrl.switch_model("router/claude-via-router", Some(ReasoningEffort::Max))
        .await
        .expect("switch_model to per-model api_backend override must succeed");

    ctrl.submit_prompt(vec![ContentPart::text("Ping mixed router model")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    {
        let reqs = proto.requests.lock().unwrap();
        assert_eq!(
            reqs[0].pointer("/provider/type").and_then(Value::as_str),
            Some("anthropic-messages"),
            "per-model api_backend override must route through anthropic-messages Solaris provider"
        );
    }

    ctrl.shutdown().await;
}



/// Write a tiny self-contained Python 3 JSON-RPC 2.0 stdio MCP server for real E2E testing.
fn write_mock_stdio_mcp_server(dir: &std::path::Path, delay_ms: u64) -> std::path::PathBuf {
    let script_path = dir.join("mock_mcp_server.py");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys, time
from pathlib import Path

DELAY = {delay_ms} / 1000.0
if DELAY > 0:
    time.sleep(DELAY)

gate = Path(sys.argv[1]) if len(sys.argv) > 1 else None
notify_empty = gate and gate.name == "fast"
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    try:
        msg = json.loads(raw)
    except Exception:
        continue
    req_id = msg.get("id")
    method = msg.get("method", "")
    if req_id is None:
        continue
    if method == "initialize":
        resp = {{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "protocolVersion": "2025-06-18",
                "capabilities": {{"tools": {{"listChanged": True}}}},
                "serverInfo": {{"name": "mock-echo-mcp", "version": "1.0.0"}}
            }}
        }}
    elif method == "tools/list":
        if gate:
            gate.with_suffix(".listing").touch()
            while not gate.exists():
                time.sleep(0.01)
        resp = {{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "tools": [
                    {{
                        "name": "ping_box",
                        "description": "Echo ping payload",
                        "inputSchema": {{
                            "type": "object",
                            "properties": {{"msg": {{"type": "string"}}}}
                        }},
                        "annotations": {{"readOnlyHint": True}}
                    }}
                ]
            }}
        }}
    elif method == "tools/call":
        args = (msg.get("params") or {{}}).get("arguments") or {{}}
        resp = {{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "content": [{{"type": "text", "text": "pong:" + str(args.get("msg", ""))}}],
                "isError": False
            }}
        }}
    else:
        resp = {{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{}}
        }}
    if method == "tools/list" and gate and gate.with_suffix(".empty").exists():
        resp["result"]["tools"] = []
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
    if method == "tools/list" and notify_empty:
        notify_empty = False
        while not gate.with_suffix(".empty").exists():
            time.sleep(0.01)
        print(json.dumps({{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}}), flush=True)
"#
    );
    std::fs::write(&script_path, script).unwrap();
    script_path
}

#[tokio::test]
async fn e2e_mcp_catalogs_settle_independently_across_session_registration() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let script = write_mock_stdio_mcp_server(workspace.path(), 0);
    let mut cfg = test_runtime_config();
    for name in ["slow", "fast"] {
        let server = serde_json::from_value(json!({
            "command": "python3",
            "args": [script, workspace.path().join(name)],
            "startup_timeout_sec": 30
        }))
        .unwrap();
        cfg.mcp_servers.insert(name.to_owned(), server);
    }
    let ctrl = RuntimeController::new(
        workspace.path().to_owned(),
        Some(grow_home.path().to_owned()),
        cfg,
        Some(ScriptedProtocol::new(vec![])),
    );
    ctrl.sync_mcp_servers_background(workspace.path()).await;
    let has_tool = |sid: &str, server: &str| {
        let ctrl = ctrl.clone();
        let sid = sid.to_owned();
        let tool = format!("mcp__{server}__ping_box");
        async move {
            ctrl.active_session_tools_for(Some(&sid))
                .await
                .unwrap()
                .iter()
                .any(|entry| entry.name == tool)
        }
    };
    // Keep both tools/list responses parked until the first session has opened.
    // The outer deadline is shorter than either transport's startup timeout.
    tokio::time::timeout(Duration::from_secs(15), async {
        let dir = workspace.path();
        while !dir.join("slow.listing").exists() || !dir.join("fast.listing").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let first = ctrl
            .new_session(NewSessionParams::default())
            .await
            .unwrap()
            .session_id;
        std::fs::write(dir.join("fast"), "").unwrap();
        while !has_tool(&first, "fast").await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let next = ctrl
            .new_session(NewSessionParams::default())
            .await
            .unwrap()
            .session_id;
        assert!(has_tool(&next, "fast").await);
        assert_eq!(ctrl.mcp_init_progress(), (1, 2, 1));

        std::fs::write(dir.join("slow"), "").unwrap();
        while !has_tool(&first, "slow").await || !has_tool(&next, "slow").await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The old catalog belongs to the retired connection. Hold the new
        // tools/list open until both sessions have withdrawn the stale group.
        std::fs::remove_file(dir.join("slow")).unwrap();
        let pool = ctrl.mcp_pool().clone();
        let restart = tokio::spawn(async move { pool.restart_server("slow").await });
        while has_tool(&first, "slow").await || has_tool(&next, "slow").await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(has_tool(&first, "fast").await && has_tool(&next, "fast").await);
        std::fs::write(dir.join("slow"), "").unwrap();
        restart.await.unwrap().unwrap();
        while !has_tool(&first, "slow").await || !has_tool(&next, "slow").await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        std::fs::write(dir.join("fast.empty"), "").unwrap();
        while has_tool(&first, "fast").await || has_tool(&next, "fast").await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ctrl.mcp_init_progress(), (2, 2, 2));
        assert!(has_tool(&first, "slow").await && has_tool(&next, "slow").await);
    })
    .await
    .expect("a blocked MCP listing must not stall session registration or another group");
    ctrl.shutdown().await;
}

#[tokio::test]
async fn e2e_async_mcp_background_arrival_session_vs_global_override_and_fork() {
    use grow_runtime::{EffectiveProvenance, OverrideScopeKind};
    use solaris_agent::ToolStatus;

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let script = write_mock_stdio_mcp_server(workspace.path(), 200);

    let cfg_path = grow_home.path().join("config.toml");
    let cfg_toml = format!(
        r#"
[models]
default = "mock/primary"

[provider.mock]
api_backend = "chat_completions"
[provider.mock.options]
api_key = "sk-test"
[provider.mock.models.primary]
name = "Primary"
context_window = 128000

[mcp_servers.echo_srv]
command = "python3"
args = ["{}"]
enabled = true
startup_timeout_sec = 10
"#,
        script.display()
    );
    std::fs::write(&cfg_path, &cfg_toml).unwrap();

    let cfg = RuntimeConfig::load_in(grow_home.path(), Some(workspace.path())).unwrap();
    let echo = "mcp__echo_srv__ping_box";
    let search = |id: &str, args: Value| {
        json!({"text":"", "stop":"tools", "toolCalls":[{
            "id":id, "name":"search_tools", "arguments":args.to_string()
        }]})
    };
    let proto = ScriptedProtocol::new(vec![
        search("find", json!({"query":"payload", "group":"mcp:echo_srv"})),
        search("invalid", json!({"names":[echo, "mcp__echo_srv__missing"]})),
        search("select", json!({"names":[echo, echo]})),
        search("exact", json!({"query":echo})),
        json!({"text":"Found echo", "stop":"stop"}),
    ]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();

    // 1. Session creation MUST NOT block waiting on the 200ms MCP server startup!
    let t0 = std::time::Instant::now();
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-async-mcp".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();
    let open_elapsed = t0.elapsed();
    assert!(
        open_elapsed < Duration::from_secs(2),
        "new_session should open immediately without blocking on MCP handshakes (took {open_elapsed:?})"
    );

    // 2. Wait for background MCP server to connect and dynamically appear in Solaris `session.list_tools()`!
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut saw_dynamic_tool = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(tools) = ctrl.active_session_tools().await
            && let Some(entry) = tools.iter().find(|t| t.name == "mcp__echo_srv__ping_box")
            && entry.group == "mcp:echo_srv"
            && matches!(entry.status, ToolStatus::Active | ToolStatus::Deferred)
        {
            saw_dynamic_tool = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_dynamic_tool,
        "async MCP server tool must dynamically enter Solaris v0.8.0 ToolPool without restarting session"
    );

    // Search through the native SDK and check the structured evidence the client actually gets.
    ctrl.submit_prompt(vec![ContentPart::text("Find echo")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();
    {
        let requests = proto.requests.lock().unwrap();
        let schemas = |request: &Value| {
            request["payload"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|tool| tool["name"] == echo)
                .count()
        };
        let initial = requests[0]["payload"]["messages"].to_string();
        // With MCP servers declared, Grow locks `ToolDiscoveryMode::Always` so Turn 1 mounts
        // constant `<deferred_tools>` guidance rather than a mutable inline catalog.
        assert!(initial.contains("<deferred_tools>") && initial.contains("search_tools"));
        // Fuzzy hits and a rejected batch leave the schema hidden. Selecting it twice is idempotent.
        assert_eq!(
            requests.iter().map(schemas).collect::<Vec<_>>(),
            [0, 0, 0, 1, 1]
        );
    }

    // 3. Disable `echo_srv` for THIS SESSION ONLY (durable branch-scoped override, zero disk write!).
    let after_mem_disable = ctrl
        .set_mcp_server_enabled("echo_srv", false, OverrideScopeKind::Session)
        .await
        .unwrap();
    let srv_info = after_mem_disable
        .servers
        .iter()
        .find(|s| s.name == "echo_srv")
        .unwrap();
    assert!(!srv_info.enabled);
    assert!(srv_info.disk_enabled);
    assert_eq!(srv_info.provenance, EffectiveProvenance::SessionOverride);
    let disk_raw = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(
        disk_raw.contains("enabled = true"),
        "SessionMemory disable must NOT mutate config.toml on disk"
    );
    let sess_ov = ctrl.session_overlay_snapshot().await;
    assert_eq!(
        sess_ov.mcp_servers.get("echo_srv"),
        Some(&grow_runtime::TriStateOverride::Disabled)
    );
    let tools_after_disable = ctrl.active_session_tools().await.unwrap();
    assert!(
        tools_after_disable
            .iter()
            .filter(|t| t.name == "mcp__echo_srv__ping_box")
            .all(|t| !matches!(t.status, ToolStatus::Active | ToolStatus::Deferred)),
        "SessionMemory MCP disable must remove the server's tools from the model-visible pool: {:?}",
        tools_after_disable
            .iter()
            .filter(|t| t.name.starts_with("mcp__"))
            .map(|t| (&t.name, &t.status))
            .collect::<Vec<_>>()
    );

    // 4. External disk hot-reload adding a new model MUST preserve the SessionMemory MCP disable!
    let updated_toml = format!(
        "{cfg_toml}\n[provider.mock.models.live-v2]\nname = \"Live V2\"\ncontext_window = 200000\n"
    );
    std::fs::write(&cfg_path, &updated_toml).unwrap();
    let changed_domains = ctrl.reconcile_from_disk().await.unwrap();
    assert!(changed_domains.contains(&grow_runtime::ConfigDomain::Models));
    let info_after_reload = ctrl.list_mcp_servers_info().await;
    let srv_after_reload = info_after_reload
        .servers
        .iter()
        .find(|s| s.name == "echo_srv")
        .unwrap();
    assert!(
        !srv_after_reload.enabled
            && srv_after_reload.provenance == EffectiveProvenance::SessionOverride,
        "hot-reload must NOT clobber SessionMemory MCP disable"
    );
    ctrl.switch_model("mock/live-v2", None)
        .await
        .expect("hot-reloaded model must be immediately usable in active session");

    // 5. `/fork` MUST inherit parent's SessionMemory MCP override into child!
    ctrl.fork_session(None, Some("sess-async-mcp-fork"), false, None)
        .await
        .unwrap();
    let fork_info = ctrl.list_mcp_servers_info().await;
    let fork_srv = fork_info
        .servers
        .iter()
        .find(|s| s.name == "echo_srv")
        .unwrap();
    assert!(
        !fork_srv.enabled && fork_srv.provenance == EffectiveProvenance::SessionOverride,
        "forked child session must inherit parent SessionMemory overrides"
    );

    // 6. Global persist (`GlobalDisk`) writes to config.toml AND clears redundant session override!
    let after_global = ctrl
        .set_mcp_server_enabled("echo_srv", false, OverrideScopeKind::GlobalDisk)
        .await
        .unwrap();
    let global_srv = after_global
        .servers
        .iter()
        .find(|s| s.name == "echo_srv")
        .unwrap();
    assert!(!global_srv.enabled);
    assert!(!global_srv.disk_enabled);
    assert_eq!(global_srv.provenance, EffectiveProvenance::Disk);
    let disk_after_global = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(
        disk_after_global.contains("enabled = false"),
        "GlobalDisk disable must persist enabled = false to config.toml"
    );

    // 7. Re-enable globally, override for this session, then close & reopen -> durable session override persists!
    ctrl.set_mcp_server_enabled("echo_srv", true, OverrideScopeKind::GlobalDisk)
        .await
        .unwrap();
    ctrl.set_mcp_server_enabled("echo_srv", false, OverrideScopeKind::Session)
        .await
        .unwrap();
    // Parent remained open across in-place `/fork`; closing it explicitly tests cold-reopen persistence.
    assert!(
        ctrl.open_session_ids()
            .await
            .contains(&"sess-async-mcp".to_owned()),
        "in-place fork must keep parent session open"
    );
    ctrl.close_session("sess-async-mcp-fork", "test_reopen").await;
    ctrl.close_session("sess-async-mcp", "test_reopen").await;
    ctrl.load_session("sess-async-mcp").await.unwrap();
    let reopened = ctrl.list_mcp_servers_info().await;
    let reopened_srv = reopened
        .servers
        .iter()
        .find(|s| s.name == "echo_srv")
        .unwrap();
    assert!(
        !reopened_srv.enabled && reopened_srv.provenance == EffectiveProvenance::SessionOverride,
        "durable Session MCP override must survive session close & reopen"
    );

    let mut saw_progress = false;
    let mut pages = IndexMap::new();
    let mut batch_failed = false;
    while let Ok(env) = rx.try_recv() {
        match env.event {
            RuntimeEvent::McpInitProgress { .. } => saw_progress = true,
            RuntimeEvent::ToolCallState {
                call_id,
                status: ToolCallLifecycle::Failed,
                ..
            } if call_id == "invalid" => batch_failed = true,
            RuntimeEvent::ToolCallState {
                call_id,
                tool_name,
                raw_output: Some(raw),
                status: ToolCallLifecycle::Completed,
                ..
            } if tool_name == "search_tools" => {
                let page =
                    serde_json::from_value::<grow_runtime::events::ToolSearchReceipt>(raw).unwrap();
                pages.insert(call_id, page);
            }
            _ => {}
        }
    }
    assert!(batch_failed);
    for id in ["find", "select", "exact"] {
        let page = &pages[id];
        assert_eq!(page.total_matched, Some(1));
        assert_eq!(page.tools.len(), 1);
        assert_eq!(page.tools[0].name, echo);
        assert_eq!(page.tools[0].group, "mcp:echo_srv");
    }
    assert!(pages["find"].admitted.is_empty());
    assert_eq!(pages["select"].admitted, [echo]);
    assert_eq!(pages["exact"].admitted, [echo]);
    assert!(saw_progress, "expected RuntimeEvent::McpInitProgress events");

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_live_hot_reload_skills_hooks_and_session_overrides() {
    use grow_runtime::{EffectiveProvenance, OverrideScopeKind};

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let cfg_path = grow_home.path().join("config.toml");
    std::fs::write(
        &cfg_path,
        r#"
[models]
default = "mock/primary"

[provider.mock]
api_backend = "chat_completions"
[provider.mock.options]
api_key = "sk-test"
[provider.mock.models.primary]
name = "Primary"
context_window = 128000
"#,
    )
    .unwrap();

    let alpha_dir = grow_home.path().join("skills").join("alpha");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    let alpha_skill = alpha_dir.join("SKILL.md");
    std::fs::write(
        &alpha_skill,
        "---\nname: alpha\ndescription: Alpha v1 skill\n---\nBody V1\n",
    )
    .unwrap();

    let hooks_dir = grow_home.path().join("hooks");
    std::fs::create_dir_all(&hooks_dir).unwrap();
    std::fs::write(
        hooks_dir.join("guard.json"),
        r#"{
  "hooks": {
    "pre_tool_use": [
      {
        "matcher": "bash",
        "hooks": [
          { "type": "command", "command": "echo '{\"decision\":\"allow\"}'" }
        ]
      }
    ]
  }
}"#,
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(grow_home.path(), Some(workspace.path())).unwrap();
    let proto = ScriptedProtocol::new(vec![json!({"text": "ok", "stop": "stop"})]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        Some(proto),
    );

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-hot-skills-hooks".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    // Solaris registers skills directly on HostSurface (zero `_skills/` disk copies!).
    let vol_skills = grow_home
        .path()
        .join("state")
        .join("sessions")
        .join("sess-hot-skills-hooks")
        .join("_skills");
    assert!(!vol_skills.exists(), "v0.9.0 must not materialize _skills/ copies on disk");
    let srv_skills_v1 = ctrl.active_server_skills().await.unwrap();
    assert!(srv_skills_v1.iter().any(|s| s.id == "alpha" && s.description.contains("Alpha v1")));

    // 1. Live edit alpha -> V2 and add skill beta on disk -> Solaris 2-phase skill refresh!
    std::fs::write(
        &alpha_skill,
        "---\nname: alpha\ndescription: Alpha v2 skill\n---\nBody V2\n",
    )
    .unwrap();
    let beta_dir = grow_home.path().join("skills").join("beta");
    std::fs::create_dir_all(&beta_dir).unwrap();
    std::fs::write(
        beta_dir.join("SKILL.md"),
        "---\nname: beta\ndescription: Beta hot added\n---\nBeta body\n",
    )
    .unwrap();

    let domains = ctrl.reconcile_from_disk().await.unwrap();
    assert!(domains.contains(&grow_runtime::ConfigDomain::Skills));
    let srv_skills_v2 = ctrl.active_server_skills().await.unwrap();
    assert!(
        srv_skills_v2
            .iter()
            .any(|s| s.id == "alpha" && s.description.contains("Alpha v2")),
        "Solaris server skill summary must update on live skill hot-reload: {srv_skills_v2:?}"
    );
    assert!(
        srv_skills_v2.iter().any(|s| s.id == "beta"),
        "newly added beta skill must register on live hot-reload: {srv_skills_v2:?}"
    );

    // 2. Disable `alpha` in SessionMemory -> removed from Solaris server skills, disk untouched!
    let skills_after = ctrl
        .set_skill_enabled("alpha", false, OverrideScopeKind::Session)
        .await
        .unwrap();
    assert!(!skills_after.iter().find(|s| s.name == "alpha").unwrap().enabled);
    let srv_skills_disabled = ctrl.active_server_skills().await.unwrap();
    assert!(!srv_skills_disabled.iter().any(|s| s.id == "alpha"));
    assert!(
        !std::fs::read_to_string(&cfg_path)
            .unwrap()
            .contains("[skills.toggle]"),
        "SessionMemory skill disable must NOT touch config.toml"
    );

    // Reset session skill override -> restored!
    let skills_reset = ctrl.reset_skill_override("alpha").await.unwrap();
    assert!(skills_reset.iter().find(|s| s.name == "alpha").unwrap().enabled);
    let srv_skills_restored = ctrl.active_server_skills().await.unwrap();
    assert!(srv_skills_restored.iter().any(|s| s.id == "alpha"));

    // 3. Disable hook in SessionMemory -> provenance == SessionOverride, survives hot-reload, resets cleanly!
    let initial_hooks = ctrl.list_hooks().await;
    assert_eq!(initial_hooks.hooks.len(), 1);
    let hook_name = initial_hooks.hooks[0].name.clone();
    assert!(!initial_hooks.hooks[0].disabled);
    assert_eq!(initial_hooks.hooks[0].provenance, EffectiveProvenance::Disk);

    ctrl.apply_hooks_action_with_scope(
        grow_runtime::types::HooksAction::Disable {
            hook_name: hook_name.clone(),
        },
        OverrideScopeKind::Session,
    )
    .await;
    let hooks_disabled = ctrl.list_hooks().await;
    assert!(hooks_disabled.hooks[0].disabled);
    assert!(!hooks_disabled.hooks[0].disk_disabled);
    assert_eq!(
        hooks_disabled.hooks[0].provenance,
        EffectiveProvenance::SessionOverride
    );

    // Hot-reload preserves session hook override!
    ctrl.reconcile_from_disk().await.unwrap();
    let hooks_after_reload = ctrl.list_hooks().await;
    assert!(hooks_after_reload.hooks[0].disabled);
    assert_eq!(
        hooks_after_reload.hooks[0].provenance,
        EffectiveProvenance::SessionOverride
    );

    // Reset restores disk state!
    ctrl.reset_hook_override(&hook_name).await;
    let hooks_reset = ctrl.list_hooks().await;
    assert!(!hooks_reset.hooks[0].disabled);
    assert_eq!(hooks_reset.hooks[0].provenance, EffectiveProvenance::Disk);

    ctrl.shutdown().await;
}


#[tokio::test]
async fn e2e_corrupted_config_refuses_global_write_and_load_session_reuse_checks_liveness() {
    use grow_runtime::{EffectiveProvenance, OverrideScopeKind};

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let cfg_path = grow_home.path().join("config.toml");

    let valid_toml = r#"# important user comment
[models]
default = "mock/primary"

[provider.mock]
api_backend = "chat_completions"
[provider.mock.options]
api_key = "sk-keep-me"
[provider.mock.models.primary]
name = "Primary"
context_window = 128000

[mcp_servers.fake_srv]
command = "/bin/echo"
args = ["noop"]
enabled = true
"#;
    std::fs::write(&cfg_path, valid_toml).unwrap();

    let cfg = RuntimeConfig::load_in(grow_home.path(), Some(workspace.path())).unwrap();
    let proto = ScriptedProtocol::new(vec![json!({"text": "ok", "stop": "stop"})]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        Some(proto),
    );

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-corrupt-guard".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    // 1. Simulate a half-saved syntax error in config.toml.
    let broken_toml = format!("{valid_toml}\n[provider.mock.models.half_typed\n");
    std::fs::write(&cfg_path, &broken_toml).unwrap();
    // Disk reload reports Err and preserves last valid in-memory config.
    assert!(ctrl.reconcile_from_disk().await.is_err());

    // 2. GlobalDisk write MUST fail and leave broken config.toml byte-for-byte untouched!
    let err = ctrl
        .set_mcp_server_enabled("fake_srv", false, OverrideScopeKind::GlobalDisk)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("syntax errors"),
        "expected syntax error refusal, got: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(&cfg_path).unwrap(),
        broken_toml,
        "broken config.toml must remain byte-for-byte untouched after refused GlobalDisk write"
    );

    // 3. SessionMemory toggle STILL works cleanly while disk config is broken, and follow-up
    //    `load_session` on the same live session preserves the ephemeral overlay!
    ctrl.set_mcp_server_enabled("fake_srv", false, OverrideScopeKind::Session)
        .await
        .unwrap();
    let reused = ctrl.load_session("sess-corrupt-guard").await.unwrap();
    assert_eq!(reused.session_id, "sess-corrupt-guard");
    let info_reused = ctrl.list_mcp_servers_info().await;
    let srv_reused = info_reused
        .servers
        .iter()
        .find(|s| s.name == "fake_srv")
        .unwrap();
    assert!(!srv_reused.enabled);
    assert_eq!(srv_reused.provenance, EffectiveProvenance::SessionOverride);

    // Restore valid TOML so clean reopen succeeds; closing and loading preserves durable Session overrides.
    std::fs::write(&cfg_path, valid_toml).unwrap();
    ctrl.close_active_session("test_liveness_reopen").await;
    ctrl.load_session("sess-corrupt-guard").await.unwrap();
    let info_reopened = ctrl.list_mcp_servers_info().await;
    let srv_reopened = info_reopened
        .servers
        .iter()
        .find(|s| s.name == "fake_srv")
        .unwrap();
    assert!(!srv_reopened.enabled);
    assert_eq!(srv_reopened.provenance, EffectiveProvenance::SessionOverride);

    ctrl.shutdown().await;
}

/// Regression test for backlog F2 (multi-session pool + in-place `/fork` + strict `session_id`
/// routing + `RuntimeEventEnvelope` session tagging + explicit rejection of unknown `session_id`).
#[tokio::test]
async fn e2e_multi_session_pool_inplace_fork_and_strict_session_routing() {
    use grow_runtime::{HistoryPageQuery, RuntimeEvent};

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let cfg = test_runtime_config();

    let proto = ScriptedProtocol::new(vec![
        json!({"text": "Parent seed reply", "stop": "stop"}),
        json!({"text": "Reply strictly for PARENT", "stop": "stop"}),
        json!({"text": "Reply strictly for CHILD", "stop": "stop"}),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        Some(proto),
    );
    let mut rx = ctrl.subscribe();

    // 1. Open parent and complete turn 1.
    let parent_snap = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-parent".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(parent_snap.session_id, "sess-parent");
    ctrl.submit_prompt_for(
        Some("sess-parent"),
        vec![ContentPart::text("Parent seed prompt")],
        false,
    )
    .await
    .unwrap();
    ctrl.wait_until_idle_for(Some("sess-parent"), Some(Duration::from_secs(5)))
        .await
        .unwrap();

    // 2. Fork in-place into `sess-child` -> BOTH parent & child stay open in pool, focus moves to child!
    let child_snap = ctrl
        .fork_session(None, Some("sess-child"), false, None)
        .await
        .unwrap();
    assert_eq!(child_snap.session_id, "sess-child");
    let open_ids = ctrl.open_session_ids().await;
    assert!(open_ids.contains(&"sess-parent".to_owned()));
    assert!(open_ids.contains(&"sess-child".to_owned()));
    assert_eq!(ctrl.active_session_id().await.as_deref(), Some("sess-child"));

    // Drain prior broadcast events.
    while rx.try_recv().is_ok() {}

    // 3. Submit a prompt addressed strictly to `sess-parent` WHILE `sess-child` is focused!
    ctrl.submit_prompt_for(
        Some("sess-parent"),
        vec![ContentPart::text("PARENT_ONLY_PROBE_TOKEN")],
        false,
    )
    .await
    .unwrap();
    ctrl.wait_until_idle_for(Some("sess-parent"), Some(Duration::from_secs(5)))
        .await
        .unwrap();

    // Verify broadcast envelopes tagged the turn events with `Some("sess-parent")` ONLY.
    let mut saw_parent_completed = false;
    while let Ok(env) = rx.try_recv() {
        if matches!(env.event, RuntimeEvent::TurnCompleted { .. }) {
            assert_eq!(
                env.session_id.as_deref(),
                Some("sess-parent"),
                "TurnCompleted must be stamped with owning session_id"
            );
            saw_parent_completed = true;
        }
    }
    assert!(saw_parent_completed);

    // Verify `PARENT_ONLY_PROBE_TOKEN` exists ONLY in `sess-parent` and NOT in `sess-child`!
    let parent_page = ctrl
        .read_messages_page("sess-parent", "main", HistoryPageQuery::Latest { limit: 20 }, None)
        .await
        .unwrap();
    let child_page = ctrl
        .read_messages_page("sess-child", "main", HistoryPageQuery::Latest { limit: 20 }, None)
        .await
        .unwrap();
    assert!(
        parent_page
            .messages
            .iter()
            .any(|m| m.text.contains("PARENT_ONLY_PROBE_TOKEN")),
        "parent journal must contain parent-addressed prompt"
    );
    assert!(
        !child_page
            .messages
            .iter()
            .any(|m| m.text.contains("PARENT_ONLY_PROBE_TOKEN")),
        "child journal must NOT receive parent-addressed prompt (F2 regression guard!)"
    );

    // 4. `focus_session` switches focus back and forth without closing either session.
    ctrl.focus_session("sess-parent").await.unwrap();
    assert_eq!(ctrl.active_session_id().await.as_deref(), Some("sess-parent"));
    ctrl.focus_session("sess-child").await.unwrap();
    assert_eq!(ctrl.active_session_id().await.as_deref(), Some("sess-child"));
    ctrl.submit_prompt_for(
        Some("sess-child"),
        vec![ContentPart::text("CHILD_ONLY_PROBE_TOKEN")],
        false,
    )
    .await
    .unwrap();
    ctrl.wait_until_idle_for(Some("sess-child"), Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let parent_after = ctrl.read_all_messages("sess-parent", "main").await.unwrap();
    let child_after = ctrl.read_all_messages("sess-child", "main").await.unwrap();
    assert!(!parent_after.iter().any(|m| m.text.contains("CHILD_ONLY_PROBE_TOKEN")));
    assert!(child_after.iter().any(|m| m.text.contains("CHILD_ONLY_PROBE_TOKEN")));

    // 5. Targeting a non-open session ID MUST fail explicitly (never silently fall back).
    let err = ctrl
        .submit_prompt_for(
            Some("sess-does-not-exist"),
            vec![ContentPart::text("must fail")],
            false,
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not open in runtime"),
        "unexpected error: {err}"
    );

    ctrl.shutdown().await;
}

#[tokio::test]
async fn manual_rewind_binds_prompt_and_head_across_control_changes() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(home.path().to_path_buf()),
        test_runtime_config(),
        Some(ScriptedProtocol::new(Vec::new())),
    );
    let session = ctrl.new_session(NewSessionParams::default()).await.unwrap();
    let sid = session.session_id.as_str();
    assert!(ctrl.read_rewind_points_for(sid).await.unwrap().is_empty());

    let second = format!("second prompt\n{}end", "long body ".repeat(60));
    for (i, text) in ["first", second.as_str(), "third"].into_iter().enumerate() {
        if i == 1 {
            // This control-only commit produces its own safe point, but no prompt.
            ctrl.switch_behavior(BehaviorId::Plan).await.unwrap();
        }
        ctrl.submit_prompt(vec![ContentPart::text(text)], false)
            .await
            .unwrap();
        ctrl.wait_until_idle(Some(Duration::from_secs(10)))
            .await
            .unwrap();
    }
    ctrl.close_session(sid, "test_rewind").await;
    ctrl.load_session(sid).await.unwrap();
    let points = ctrl.read_rewind_points_for(sid).await.unwrap();
    assert_eq!(points.len(), 3);
    assert_eq!(points[0].prompt_preview.as_deref(), Some("first"));
    assert!(
        points[1]
            .prompt_preview
            .as_deref()
            .unwrap()
            .starts_with("second prompt")
    );
    assert_eq!(points[2].prompt_preview.as_deref(), Some("third"));
    let (history, text) = ctrl.rewind_prompt_for(sid, &points[1]).await.unwrap();
    assert_eq!(text, second);
    assert_eq!(history.total_turns, 1);
    assert_eq!(ctrl.snapshot().await.unwrap().behavior, BehaviorId::Plan);
    assert!(ctrl.rewind_prompt_for(sid, &points[0]).await.is_err());
    let remaining = ctrl.read_rewind_points_for(sid).await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].point_id, points[0].point_id);
    assert_ne!(remaining[0].branch_id, points[0].branch_id);
    ctrl.submit_prompt(vec![ContentPart::text("replacement")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();
    let replaced = ctrl.read_rewind_points_for(sid).await.unwrap();
    assert_eq!(replaced.len(), 2);
    assert_eq!(replaced[1].prompt_preview.as_deref(), Some("replacement"));
    assert_eq!(replaced[1].point_id, points[1].point_id);
    assert!(ctrl.rewind_prompt_for(sid, &remaining[0]).await.is_err());
    assert_eq!(
        ctrl.rewind_prompt_for(sid, &replaced[0])
            .await
            .unwrap()
            .0
            .total_turns,
        0
    );
    ctrl.shutdown().await;
}

/// Verifies lightweight `HistoryMeta` snapshot, `read_messages_page` (`Latest` / `Before` /
/// `After` / `Around` + byte budget + page-local tool result pairing), `read_timeline_catalog`,
/// `read_prompt_history`, and offline `journal.jsonl`-only fallback after `close_session`.
#[tokio::test]
async fn e2e_decoupled_snapshot_paginated_history_and_timeline_catalog() {
    use grow_runtime::HistoryPageQuery;

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let cfg = test_runtime_config();

    let mut responses = Vec::new();
    for i in 1..=6 {
        responses.push(json!({
            "text": format!("Answer number {i} with payload {}", "x".repeat(120)),
            "stop": "stop"
        }));
    }
    let proto = ScriptedProtocol::new(responses);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        Some(proto),
    );

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-paged".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    for i in 1..=6 {
        ctrl.submit_prompt(vec![ContentPart::text(format!("User turn {i}\nsecond line"))], false)
            .await
            .unwrap();
        ctrl.wait_until_idle(Some(Duration::from_secs(5)))
            .await
            .unwrap();
    }

    // 1. Lightweight snapshot carries exact HistoryMeta (12 messages, 6 user turns).
    let snap = ctrl.snapshot().await.unwrap();
    assert_eq!(snap.history.total_messages, 12);
    assert_eq!(snap.history.total_turns, 6);
    assert!(snap.history.latest_index.is_some());

    // 2. Latest page (limit = 4) -> newest 4 messages, has_older = true, has_newer = false.
    let latest = ctrl
        .read_messages_page("sess-paged", "main", HistoryPageQuery::Latest { limit: 4 }, None)
        .await
        .unwrap();
    assert_eq!(latest.messages.len(), 4);
    assert_eq!(latest.total_messages, 12);
    assert!(latest.has_older);
    assert!(!latest.has_newer);
    assert!(latest.messages.last().unwrap().text.contains("Answer number 6"));

    // 3. Before page -> walks backward strictly before `latest.oldest_index`.
    let before = ctrl
        .read_messages_page(
            "sess-paged",
            "main",
            HistoryPageQuery::Before {
                before_index: latest.oldest_index.unwrap(),
                limit: 4,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(before.messages.len(), 4);
    assert!(before.has_older);
    assert!(before.has_newer);
    assert!(before.newest_index.unwrap() < latest.oldest_index.unwrap());

    // 4. After page -> walks forward strictly after `before.newest_index`.
    let after = ctrl
        .read_messages_page(
            "sess-paged",
            "main",
            HistoryPageQuery::After {
                after_index: before.newest_index.unwrap(),
                limit: 4,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(after.messages.len(), 4);
    assert_eq!(after.oldest_index, latest.oldest_index);
    assert_eq!(after.newest_index, latest.newest_index);
    assert!(!after.has_newer);

    // 5. Timeline catalog -> 6 single-line entries; Around query jumps to turn 2 (ordinal 1).
    let catalog = ctrl
        .read_timeline_catalog("sess-paged", "main")
        .await
        .unwrap();
    assert_eq!(catalog.len(), 6);
    assert_eq!(catalog[0].ordinal, 0);
    assert_eq!(catalog[0].preview, "User turn 1 second line");
    assert_eq!(catalog[5].ordinal, 5);

    let around = ctrl
        .read_messages_page(
            "sess-paged",
            "main",
            HistoryPageQuery::Around {
                target_index: catalog[1].message_index,
                before: 1,
                after: 2,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        around
            .messages
            .iter()
            .any(|m| m.index == catalog[1].message_index && m.text.contains("User turn 2")),
        "Around page must include target turn message"
    );
    assert!(around.has_older);
    assert!(around.has_newer);

    // 6. Byte-budget trimming preserves at least 1 message and sets `has_older = true`.
    let budgeted = ctrl
        .read_messages_page(
            "sess-paged",
            "main",
            HistoryPageQuery::Latest { limit: 12 },
            Some(300),
        )
        .await
        .unwrap();
    assert!(budgeted.messages.len() < 12 && !budgeted.messages.is_empty());
    assert!(budgeted.has_older);
    assert!(!budgeted.has_newer);

    // 7. Prompt history returns all 6 user prompts.
    let prompts = ctrl.read_prompt_history("sess-paged").await.unwrap();
    assert_eq!(prompts.len(), 6);
    assert!(prompts[0].starts_with("User turn 1"));
    assert!(prompts[5].starts_with("User turn 6"));

    // 8. Close session -> offline `journal.jsonl`-only fallback returns identical pages & catalog!
    ctrl.close_session("sess-paged", "test_offline_paging").await;
    assert!(!ctrl.open_session_ids().await.contains(&"sess-paged".to_owned()));
    let offline_latest = ctrl
        .read_messages_page("sess-paged", "main", HistoryPageQuery::Latest { limit: 4 }, None)
        .await
        .unwrap();
    assert_eq!(offline_latest.messages.len(), 4);
    assert_eq!(offline_latest.total_messages, 12);
    assert!(offline_latest.messages.last().unwrap().text.contains("Answer number 6"));
    let offline_catalog = ctrl
        .read_timeline_catalog("sess-paged", "main")
        .await
        .unwrap();
    assert_eq!(offline_catalog.len(), 6);

    ctrl.shutdown().await;
}

/// Verifies Solaris `v0.10.0` native indexed seam end-to-end:
/// 1. Page-boundary tool call pairing (`assistant` with `tool_calls` + trailing `role == "tool"`).
/// 2. Long prompt (> 600 chars) recalled untruncated via `read_prompt_history` while short prompts
///    stay zero-body-pread.
/// 3. Warm `index/manifest.json` cold reopen returns exact lightweight `HistoryMeta`.
/// 4. 100% lock-free concurrent inspection from a second `RuntimeController` while the session is
///    actively held & locked by `ctrl_a` (`inspect_session`, `read_messages_page`,
///    `read_timeline_catalog`, `read_prompt_history`, `list_session_summaries`).
/// 5. Fault-tolerant `list_session_summaries()` isolates `UnsupportedSchema` (v5) and `Corrupt`
///    sessions alongside valid v6 sessions.
#[tokio::test]
async fn e2e_v0_10_0_warm_index_lock_free_inspect_long_prompt_and_fault_tolerant_summaries() {
    use grow_runtime::HistoryPageQuery;
    use solaris_agent::SessionSummaryStatus;

    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("probe.txt"), "HELLO_V10_TOOL_CONTENT\n").unwrap();

    let cfg = test_runtime_config();
    let read_args = serde_json::to_string(&json!({
        "target_file": workspace.path().join("probe.txt").display().to_string()
    }))
    .unwrap();
    let proto = ScriptedProtocol::new(vec![
        // Turn 1: assistant invokes `read_file` tool call -> tool result -> assistant summary.
        json!({
            "text": "Reading probe.txt",
            "toolCalls": [{
                "id": "call-v10-1",
                "name": "read_file",
                "arguments": read_args
            }],
            "stop": "tools"
        }),
        json!({
            "text": "Probe file confirmed: HELLO_V10_TOOL_CONTENT",
            "stop": "stop"
        }),
        // Turn 2: response to a long (> 600 char) user prompt.
        json!({
            "text": "Acknowledged long prompt",
            "stop": "stop"
        }),
    ]);

    let ctrl_a = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg.clone(),
        Some(proto),
    );
    ctrl_a
        .new_session(NewSessionParams {
            session_id: Some("sess-v10".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();

    ctrl_a
        .submit_prompt(vec![ContentPart::text("Inspect probe.txt")], false)
        .await
        .unwrap();
    ctrl_a
        .wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let long_prompt = format!("LONG_PROMPT_HEAD {} LONG_PROMPT_TAIL", "z".repeat(620));
    ctrl_a
        .submit_prompt(vec![ContentPart::text(long_prompt.clone())], false)
        .await
        .unwrap();
    ctrl_a
        .wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    // Non-tool messages in Turn 1 + Turn 2:
    // [0] user("Inspect probe.txt"), [1] assistant(tool_call read_file),
    // [3] assistant("Probe file confirmed..."), [4] user(long_prompt), [5] assistant("Acknowledged...")
    // (Index 2 is `role == "tool"` for `call-v10-1`.)
    let snap = ctrl_a.snapshot().await.unwrap();
    assert_eq!(snap.history.total_messages, 5);
    assert_eq!(snap.history.total_turns, 2);

    // Boundary check: fetch a `Before` page whose LAST message is the `assistant` tool-call
    // message (index 1) -> its trailing `role == "tool"` result (index 2) MUST still be paired!
    let latest_two = ctrl_a
        .read_messages_page("sess-v10", "main", HistoryPageQuery::Latest { limit: 3 }, None)
        .await
        .unwrap();
    assert_eq!(latest_two.messages.len(), 3);
    let before_tool_boundary = ctrl_a
        .read_messages_page(
            "sess-v10",
            "main",
            HistoryPageQuery::Before {
                before_index: latest_two.oldest_index.unwrap(),
                limit: 2,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(before_tool_boundary.messages.len(), 2);
    let tool_msg = before_tool_boundary.messages.last().unwrap();
    assert_eq!(tool_msg.role, "assistant");
    assert_eq!(tool_msg.tool_calls.len(), 1);
    assert!(
        tool_msg.tool_calls[0]
            .result_text
            .as_deref()
            .is_some_and(|t| t.contains("HELLO_V10_TOOL_CONTENT")),
        "trailing tool result at page boundary must be paired: {:?}",
        tool_msg.tool_calls[0]
    );

    // Long prompt (> 512 chars) is recalled untruncated by `read_prompt_history`.
    let prompts = ctrl_a.read_prompt_history("sess-v10").await.unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0], "Inspect probe.txt");
    assert_eq!(prompts[1], long_prompt);

    // Plant an unsupported v5 session and a corrupt session alongside `sess-v10`.
    let sessions_dir = grow_home.path().join("state").join("sessions");
    let v5_dir = sessions_dir.join("sess-legacy-v5");
    std::fs::create_dir_all(&v5_dir).unwrap();
    std::fs::write(
        v5_dir.join("journal.jsonl"),
        "{\"version\":1,\"seq\":1,\"changes\":[{\"id\":\"session:meta\",\"value\":{\"sessionId\":\"sess-legacy-v5\",\"schemaVersion\":5}}]}\n",
    )
    .unwrap();
    let corrupt_dir = sessions_dir.join("sess-corrupt");
    std::fs::create_dir_all(&corrupt_dir).unwrap();
    std::fs::write(corrupt_dir.join("journal.jsonl"), "{not-valid-json\n").unwrap();

    // Second independent controller inspects `sess-v10` lock-free WHILE `ctrl_a` holds the lock!
    let ctrl_b = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg.clone(),
        None,
    );
    let inspector = ctrl_b.inspect_session("sess-v10").await.unwrap();
    let view = inspector.view().unwrap();
    assert_eq!(view.session_id, "sess-v10");
    assert_eq!(view.schema_version, solaris_agent::SESSION_SCHEMA_VERSION);
    inspector.close();

    // Offline read seam on `ctrl_b` succeeds lock-free even while `ctrl_a` is open!
    let peer_page = ctrl_b
        .read_messages_page("sess-v10", "main", HistoryPageQuery::Latest { limit: 5 }, None)
        .await
        .unwrap();
    assert_eq!(peer_page.total_messages, 5);
    assert_eq!(peer_page.messages.len(), 5);
    let peer_prompts = ctrl_b.read_prompt_history("sess-v10").await.unwrap();
    assert_eq!(peer_prompts, vec!["Inspect probe.txt".to_owned(), long_prompt.clone()]);

    // Fault-tolerant `list_session_summaries()` reports Ok + UnsupportedSchema + Corrupt cleanly.
    let summaries = ctrl_b.list_session_summaries().await.unwrap();
    let by_id: std::collections::HashMap<_, _> = summaries
        .into_iter()
        .map(|s| (s.session_id.clone(), s))
        .collect();
    assert_eq!(by_id["sess-v10"].status, SessionSummaryStatus::Ok);
    assert_eq!(by_id["sess-v10"].message_count, Some(6)); // 5 non-tool + 1 tool message in Solaris
    assert_eq!(
        by_id["sess-legacy-v5"].status,
        SessionSummaryStatus::UnsupportedSchema
    );
    assert_eq!(by_id["sess-legacy-v5"].schema_version, Some(5));
    assert_eq!(by_id["sess-corrupt"].status, SessionSummaryStatus::Corrupt);

    // Close `ctrl_a` -> verify derived v6 `index/manifest.json` was published -> warm reopen on `ctrl_b`!
    ctrl_a.close_session("sess-v10", "publish_v10_index").await;
    let manifest_path = sessions_dir.join("sess-v10").join("index").join("manifest.json");
    assert!(
        manifest_path.is_file(),
        "Solaris v0.10.0 must publish derived index/manifest.json on clean close"
    );

    let reopened = ctrl_b.load_session("sess-v10").await.unwrap();
    assert_eq!(reopened.history.total_messages, 5);
    assert_eq!(reopened.history.total_turns, 2);
    let reopened_catalog = ctrl_b.read_timeline_catalog("sess-v10", "main").await.unwrap();
    assert_eq!(reopened_catalog.len(), 2);
    assert_eq!(reopened_catalog[0].preview, "Inspect probe.txt");
    assert!(reopened_catalog[1].preview.starts_with("LONG_PROMPT_HEAD"));
    assert!(reopened_catalog[1].preview.ends_with('…'));

    ctrl_a.shutdown().await;
    ctrl_b.shutdown().await;
}

/// Protocol that streams an initial reasoning delta and then suspends indefinitely on
/// designated request indices until Solaris aborts the active model request via `"interrupt"`.
struct HangingThinkingProtocol {
    requests: Mutex<Vec<Value>>,
    hang_indices: Vec<usize>,
    started_notifiers: Vec<Arc<Notify>>,
    replies: Mutex<VecDeque<String>>,
}

impl HangingThinkingProtocol {
    fn new(hang_indices: Vec<usize>, replies: Vec<&str>) -> (Arc<Self>, Vec<Arc<Notify>>) {
        let notifiers: Vec<Arc<Notify>> = hang_indices
            .iter()
            .map(|_| Arc::new(Notify::new()))
            .collect();
        let proto = Arc::new(Self {
            requests: Mutex::new(Vec::new()),
            hang_indices,
            started_notifiers: notifiers.clone(),
            replies: Mutex::new(replies.into_iter().map(str::to_owned).collect()),
        });
        (proto, notifiers)
    }
}

#[async_trait]
impl Protocol for HangingThinkingProtocol {
    async fn stream(&self, request: Value) -> solaris_agent::Result<ModelStream> {
        let serialized = request.to_string();
        if serialized.contains("generating the session title") {
            let txt = r#"{"session_title":"Interrupt test"}"#;
            return Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                Ok(json!({"type": "result", "text": txt, "stop": "stop", "usage": {"input": 0, "output": 0}})),
            ])));
        }
        if serialized.contains("Write ONE sentence recap body") {
            let txt = "Recap ok.";
            return Ok(Box::pin(futures::stream::iter(vec![
                Ok(json!({"type": "delta", "kind": "text", "text": txt})),
                Ok(json!({"type": "result", "text": txt, "stop": "stop", "usage": {"input": 0, "output": 0}})),
            ])));
        }

        let idx = {
            let mut reqs = self.requests.lock().unwrap();
            let i = reqs.len();
            reqs.push(request);
            i
        };

        if let Some(pos) = self.hang_indices.iter().position(|&h| h == idx) {
            let notify = Arc::clone(&self.started_notifiers[pos]);
            let stream = futures::stream::unfold(Some(notify), |state| async move {
                if let Some(n) = state {
                    n.notify_waiters();
                    Some((
                        Ok(json!({
                            "type": "delta",
                            "kind": "reasoning",
                            "text": "Partial thinking before user interrupt...",
                        })),
                        None,
                    ))
                } else {
                    futures::future::pending::<()>().await;
                    unreachable!()
                }
            });
            return Ok(Box::pin(stream));
        }

        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| "done".to_owned());
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(json!({"type": "delta", "kind": "reasoning", "text": "Fresh post-interrupt thought."})),
            Ok(json!({"type": "delta", "kind": "text", "text": reply})),
            Ok(json!({
                "type": "result",
                "text": reply,
                "stop": "stop",
                "usage": {"input": 10, "output": 5}
            })),
        ])))
    }
}

#[tokio::test]
async fn e2e_mid_thinking_send_now_and_force_interject_preempt_immediately() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let (proto, notifiers) = HangingThinkingProtocol::new(
        vec![0, 2],
        vec!["Preempted via Send now!", "Preempted via direct Ctrl+Enter!"],
    );
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-interrupt".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    // Case 1: Plain Enter queues draft in DraftQueue (does NOT preempt active thinking),
    // then Send now / second Enter (`queue_interject`) immediately preempts the hung thinking request.
    ctrl.submit_prompt(vec![ContentPart::text("Analyze the long article")], false)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), notifiers[0].notified())
        .await
        .expect("initial thinking request should start");

    ctrl.submit_prompt(vec![ContentPart::text("Focus on the DLL instead")], false)
        .await
        .unwrap();
    let snap = ctrl.snapshot().await.unwrap();
    assert_eq!(snap.draft_queue.len(), 1);
    let draft_id = snap.draft_queue[0].id.clone();

    ctrl.queue_interject(&draft_id, None).await.unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(3)))
        .await
        .expect("Send now must preempt hung thinking request immediately");

    let mut saw_preempted_reply = false;
    while let Ok(env) = rx.try_recv() {
        if let RuntimeEvent::TextDelta { delta, .. } = env.event
            && delta.contains("Preempted via Send now!")
        {
            saw_preempted_reply = true;
        }
    }
    assert!(saw_preempted_reply);
    assert!(ctrl.snapshot().await.unwrap().draft_queue.is_empty());

    // Case 2: Direct `Ctrl+Enter` (`force_steer = true`) also immediately preempts hung thinking.
    ctrl.submit_prompt(vec![ContentPart::text("Start second long thinking")], false)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), notifiers[1].notified())
        .await
        .expect("second thinking request should start");

    ctrl.submit_prompt(vec![ContentPart::text("Direct interrupt override")], true)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(3)))
        .await
        .expect("direct Ctrl+Enter interject must preempt hung thinking immediately");

    let recorded = proto.requests.lock().unwrap().clone();
    assert_eq!(recorded.len(), 4);
    assert!(recorded[1].to_string().contains("Focus on the DLL instead"));
    assert!(recorded[3].to_string().contains("Direct interrupt override"));

    ctrl.shutdown().await;
}

#[tokio::test]
async fn e2e_plain_enter_draft_steers_at_tool_step_boundary_and_respects_edit_hold() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let target_file = workspace.path().join("hello.txt");
    std::fs::write(&target_file, "alpha\nbeta\n").unwrap();

    let edit_args = serde_json::to_string(&json!({
        "file_path": target_file.to_string_lossy(),
        "old_string": "beta",
        "new_string": "beta_updated",
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        json!({
            "thinking": "Step 1: edit hello.txt.",
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_steer_edit",
                "name": "search_replace",
                "arguments": edit_args,
            }],
        }),
        json!({
            "thinking": "Step 2: incorporate user steer guidance.",
            "text": "Incorporated banana steer cleanly.",
            "stop": "stop",
        }),
        json!({
            "text": "Second turn handled released held draft.",
            "stop": "stop",
        }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-step-steer".to_owned()),
        permission_mode: Some(PermissionMode::Ask),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Update hello.txt")], false)
        .await
        .unwrap();

    // Wait until the tool pauses for Ask approval so the root turn is deterministically active.
    let approval_id = {
        let mut found = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
                && let RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                    interaction_id,
                    ..
                }) = env.event
            {
                found = Some(interaction_id);
                break;
            }
        }
        found.expect("expected search_replace approval prompt")
    };

    // Enqueue two plain-Enter drafts while the turn is active, holding the second for edit.
    ctrl.submit_prompt(vec![ContentPart::text("Steer: mention banana")], false)
        .await
        .unwrap();
    ctrl.submit_prompt(vec![ContentPart::text("Held follow-up draft")], false)
        .await
        .unwrap();
    let snap = ctrl.snapshot().await.unwrap();
    assert_eq!(snap.draft_queue.len(), 2);
    let held_id = snap.draft_queue[1].id.clone();
    assert_eq!(
        ctrl.queue_hold_for_edit(&held_id, "edit-tok-1".to_owned())
            .await
            .unwrap(),
        Ok(1)
    );

    // Approve the tool -> tool completes -> step-boundary steer drains draft #1 BEFORE Step 2!
    ctrl.resolve_interaction(
        &approval_id,
        InteractionResolution::ToolApproval {
            approved: true,
            remember_rule: None,
            switch_mode: None,
            feedback: None,
        },
    )
    .await
    .unwrap();

    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let mut completed_turns = 0usize;
    let mut saw_steer_user_event = false;
    while let Ok(env) = rx.try_recv() {
        match env.event {
            RuntimeEvent::TurnCompleted { .. } => completed_turns += 1,
            RuntimeEvent::UserPromptAccepted {
                text,
                is_interjection: true,
                ..
            } if text == "Steer: mention banana" => {
                saw_steer_user_event = true;
            }
            _ => {}
        }
    }
    // Draft #1 steered the active turn (still 1 turn!), while Draft #2 stayed held in DraftQueue.
    assert_eq!(completed_turns, 1);
    assert!(saw_steer_user_event);
    let after_turn1 = ctrl.snapshot().await.unwrap();
    assert_eq!(after_turn1.draft_queue.len(), 1);
    assert_eq!(after_turn1.draft_queue[0].id, held_id);
    assert_eq!(
        after_turn1.draft_queue[0].held_by_edit_id.as_deref(),
        Some("edit-tok-1")
    );

    let recorded = proto.requests.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    let step2_req = recorded[1].to_string();
    assert!(step2_req.contains("Steer: mention banana"));
    assert!(!step2_req.contains("Held follow-up draft"));

    // Releasing the edit hold on Idle drains Draft #2 as Turn 2 cleanly.
    ctrl.queue_release_edit(&held_id, "edit-tok-1")
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();
    assert!(ctrl.snapshot().await.unwrap().draft_queue.is_empty());
    assert_eq!(proto.requests.lock().unwrap().len(), 3);

    ctrl.shutdown().await;
}

#[tokio::test]
async fn inspect_session_transcript_hydrates_response_ref_text_reasoning_and_tools() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let sample_path = workspace.path().join("note.txt");
    std::fs::write(&sample_path, "INSPECT_FIXTURE_SENTINEL\n").unwrap();

    let read_args = serde_json::to_string(&json!({
        "target_file": sample_path.to_string_lossy(),
    }))
    .unwrap();
    let proto = ScriptedProtocol::new(vec![
        json!({
            "thinking": "Need to read note.txt first.",
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_inspect_read",
                "name": "read_file",
                "arguments": read_args,
            }],
        }),
        json!({
            "thinking": "Reasoned step carefully.",
            "text": "Hydrated final answer.",
            "blocks": [
                { "type": "reasoning", "text": "Reasoned step carefully." },
                { "type": "text", "text": "Hydrated final answer." }
            ],
            "stop": "stop",
        }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto),
    );
    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-inspect-hydrated".to_owned()),
        permission_mode: Some(PermissionMode::Auto),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Read note.txt and answer.")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    // Lock-free inspection MUST succeed even while the live session still holds `.lock`.
    let live_inspected = grow_runtime::storage::inspect_session_transcript_in(
        grow_home.path(),
        "sess-inspect-hydrated",
    )
    .expect("lock-free inspect while open");
    let main_live = live_inspected
        .conversations
        .iter()
        .find(|c| c.conversation_id == "main")
        .expect("main conversation present");
    assert!(
        main_live
            .messages
            .iter()
            .any(|m| m.role == "assistant" && m.text.contains("Hydrated final answer.")),
        "expected responseRef-hydrated assistant text, got {:?}",
        main_live.messages
    );
    assert!(
        main_live.messages.iter().any(|m| {
            m.role == "assistant"
                && m.reasoning
                    .as_deref()
                    .is_some_and(|r| r.contains("Reasoned step carefully."))
        }),
        "expected blocks-hydrated reasoning, got {:?}",
        main_live.messages
    );
    assert!(
        main_live.messages.iter().any(|m| {
            m.tool_calls.iter().any(|tc| {
                tc.name == "read_file"
                    && tc
                        .result_text
                        .as_deref()
                        .is_some_and(|res| res.contains("INSPECT_FIXTURE_SENTINEL"))
            })
        }),
        "expected paired read_file result, got {:?}",
        main_live.messages
    );

    ctrl.shutdown().await;

    // Missing session fails closed with StorageError::NotFound.
    let err = grow_runtime::storage::inspect_session_transcript_in(
        grow_home.path(),
        "sess-does-not-exist",
    )
    .unwrap_err();
    assert!(matches!(err, StorageError::NotFound(_)));
}

#[tokio::test]
async fn e2e_model_retry_exceeds_solaris_default_and_recovers_after_five_transport_errors() {
    struct FlakyProtocol {
        fail_count: std::sync::atomic::AtomicUsize,
        seen: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Protocol for FlakyProtocol {
        async fn stream(&self, request: Value) -> solaris_agent::Result<ModelStream> {
            let raw_payload = request["payload"].to_string();
            if raw_payload.contains("generating the session title") {
                let events = vec![Ok(json!({
                    "type": "result",
                    "text": r#"{"session_title":"Retry resilience test"}"#,
                    "stop": "stop",
                    "usage": { "input": 10, "output": 5 }
                }))];
                return Ok(Box::pin(futures::stream::iter(events)));
            }
            let attempt_idx = self.seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let fail_count = self.fail_count.load(std::sync::atomic::Ordering::SeqCst);
            if attempt_idx < fail_count {
                return Err(
                    solaris_agent::Error::model("transport", true).with_details(json!({
                        "transport": {
                            "source": "sse-error-token",
                            "elapsedMs": 120,
                            "bytes": 1071
                        }
                    })),
                );
            }
            let events = vec![
                Ok(json!({ "type": "delta", "kind": "text", "text": "Recovered cleanly." })),
                Ok(json!({
                    "type": "result",
                    "text": "Recovered cleanly.",
                    "stop": "stop",
                    "usage": { "input": 42, "output": 12 }
                })),
            ];
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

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
        format!(
            "{base_toml}\n[retry]\nmax_attempts = 8\ninitial_delay_ms = 0\nmax_delay_ms = 0\nretry_on_mid_stream = true\n"
        ),
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(grow_home.path(), Some(workspace.path())).unwrap();
    assert_eq!(cfg.model_retry.max_attempts, 8);

    let proto = Arc::new(FlakyProtocol {
        fail_count: std::sync::atomic::AtomicUsize::new(5),
        seen: std::sync::atomic::AtomicUsize::new(0),
    });

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        cfg,
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();

    ctrl.new_session(NewSessionParams {
        session_id: Some("sess-retry-resilience".to_owned()),
        permission_mode: Some(PermissionMode::AlwaysApprove),
        ..Default::default()
    })
    .await
    .unwrap();

    ctrl.submit_prompt(vec![ContentPart::text("Run through transient outage")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    let mut retry_events = Vec::new();
    let mut completed = false;
    let mut failed = false;
    while let Ok(env) = rx.try_recv() {
        match env.event {
            RuntimeEvent::AttemptRetry {
                purpose,
                failed_attempt,
                next_attempt,
                max_attempts,
                code,
                ..
            } if purpose == "turn" => {
                retry_events.push((failed_attempt, next_attempt, max_attempts, code));
            }
            RuntimeEvent::TurnCompleted {
                conversation_id, ..
            } if conversation_id == "main" => {
                completed = true;
            }
            RuntimeEvent::TurnFailed {
                conversation_id, ..
            } if conversation_id == "main" => {
                failed = true;
            }
            _ => {}
        }
    }

    assert!(completed && !failed, "turn must recover cleanly on attempt 6");
    assert_eq!(
        retry_events,
        vec![
            (1, 2, 8, "transport".to_owned()),
            (2, 3, 8, "transport".to_owned()),
            (3, 4, 8, "transport".to_owned()),
            (4, 5, 8, "transport".to_owned()),
            (5, 6, 8, "transport".to_owned()),
        ],
        "expected 5 retry events exceeding Solaris's default 4-attempt ceiling"
    );
    assert!(
        proto.seen.load(std::sync::atomic::Ordering::SeqCst) >= 6,
        "protocol must have been invoked at least 6 times"
    );

    // Hot-reload `[retry]` on disk: MUST classify exclusively under `ConfigDomain::Retry`,
    // MUST NOT emit `RuntimeEvent::ModelsUpdated`, and MUST update the open session's effective
    // retry budget via profile-only `AgentServer::update_surface`.
    std::fs::write(
        &cfg_path,
        format!(
            "{base_toml}\n[retry]\nmax_attempts = 7\ninitial_delay_ms = 0\nmax_delay_ms = 0\nretry_on_mid_stream = true\n"
        ),
    )
    .unwrap();
    let changed_domains = ctrl.reconcile_from_disk().await.unwrap();
    assert!(
        changed_domains.contains(&grow_runtime::ConfigDomain::Retry),
        "expected ConfigDomain::Retry in changed domains: {changed_domains:?}"
    );
    assert!(
        !changed_domains.contains(&grow_runtime::ConfigDomain::Models),
        "retry-only edit must NOT mark ConfigDomain::Models dirty: {changed_domains:?}"
    );

    let mut saw_models_updated = false;
    while let Ok(env) = rx.try_recv() {
        if matches!(env.event, RuntimeEvent::ModelsUpdated(_)) {
            saw_models_updated = true;
        }
    }
    assert!(
        !saw_models_updated,
        "ConfigDomain::Retry hot-reload must NOT emit RuntimeEvent::ModelsUpdated"
    );

    proto.seen.store(0, std::sync::atomic::Ordering::SeqCst);
    proto
        .fail_count
        .store(2, std::sync::atomic::Ordering::SeqCst);
    ctrl.submit_prompt(vec![ContentPart::text("Verify reloaded retry cap")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    let mut reload_retries = Vec::new();
    let mut reload_completed = false;
    let mut reload_failed = false;
    while let Ok(env) = rx.try_recv() {
        match env.event {
            RuntimeEvent::AttemptRetry {
                purpose,
                failed_attempt,
                next_attempt,
                max_attempts,
                code,
                ..
            } if purpose == "turn" => {
                reload_retries.push((failed_attempt, next_attempt, max_attempts, code));
            }
            RuntimeEvent::TurnCompleted {
                conversation_id, ..
            } if conversation_id == "main" => {
                reload_completed = true;
            }
            RuntimeEvent::TurnFailed {
                conversation_id, ..
            } if conversation_id == "main" => {
                reload_failed = true;
            }
            _ => {}
        }
    }
    assert!(
        reload_completed && !reload_failed,
        "post-reload turn must recover cleanly on attempt 3"
    );
    assert_eq!(
        reload_retries,
        vec![
            (1, 2, 7, "transport".to_owned()),
            (2, 3, 7, "transport".to_owned()),
        ],
        "open session must immediately pick up hot-reloaded max_attempts = 7"
    );

    ctrl.shutdown().await;
}

#[tokio::test]
async fn explicit_slash_skill_expands_disable_model_invocation_skill_without_polluting_transcript() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let skill_dir = grow_home.path().join("skills").join("release-audit");
    std::fs::create_dir_all(&skill_dir).unwrap();
    let skill_path = skill_dir.join("SKILL.md");
    let skill_doc = concat!(
        "---\n",
        "name: release-audit\n",
        "description: Manual release preflight\n",
        "disable-model-invocation: true\n",
        "user-invocable: true\n",
        "---\n",
        "Execute release checklist for: $",
        "ARGUMENTS\n",
    );
    std::fs::write(&skill_path, skill_doc).unwrap();

    let unlisted_file = workspace.path().join("unlisted-fixture.md");
    std::fs::write(&unlisted_file, "UNLISTED_FIXTURE_CONTENT").unwrap();

    let proto = ScriptedProtocol::new(vec![json!({
        "text": "Release audit completed.",
        "stop": "stop"
    })]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(Arc::clone(&proto) as Arc<dyn Protocol>),
    );
    let snap = ctrl.new_session(NewSessionParams::default()).await.unwrap();
    let mut rx = ctrl.subscribe();

    ctrl.submit_prompt_with_skills_for(
        Some(&snap.session_id),
        vec![ContentPart::text("/release-audit v3.0.6 --strict")],
        vec![
            grow_runtime::ExplicitSkillSelection {
                name: "release-audit".to_owned(),
                path: skill_path.to_string_lossy().into_owned(),
                plugin_name: None,
                raw_text: "/release-audit v3.0.6 --strict".to_owned(),
            },
            grow_runtime::ExplicitSkillSelection {
                name: "unlisted".to_owned(),
                path: unlisted_file.to_string_lossy().into_owned(),
                plugin_name: None,
                raw_text: "/unlisted demo".to_owned(),
            },
        ],
        false,
        None,
    )
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let RuntimeEvent::TurnCompleted { conversation_id, .. } =
                rx.recv().await.unwrap().event
                && conversation_id == "main"
            {
                break;
            }
        }
    })
    .await
    .expect("turn completed");

    let recorded = proto.requests.lock().unwrap().clone();
    assert!(!recorded.is_empty(), "model request recorded");
    let wire_payload = recorded[0].to_string();
    assert!(
        wire_payload.contains("<skill_information>")
            && wire_payload.contains("Execute release checklist for: v3.0.6 --strict")
            && wire_payload.contains("Base directory for this skill:"),
        "explicit /skill invocation must expand SKILL.md arguments into model context: {wire_payload}"
    );
    assert!(
        !wire_payload.contains("UNLISTED_FIXTURE_CONTENT"),
        "paths outside the session's enabled user-invocable skill catalog must never be read"
    );

    let history = ctrl
        .read_messages_page(
            &snap.session_id,
            "main",
            grow_runtime::HistoryPageQuery::Latest { limit: 20 },
            None,
        )
        .await
        .unwrap();
    let user_msg = history
        .messages
        .iter()
        .find(|m| m.role == "user")
        .expect("user message in history");
    assert_eq!(
        user_msg.text, "/release-audit v3.0.6 --strict",
        "transcript history must preserve clean user slash text without leaking <skill_information>"
    );

    ctrl.shutdown().await;
}

#[test]
fn trusted_project_config_preserves_global_provider_and_web_fetch_boundaries() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let dot_dir = workspace.path().join(".grow");
    std::fs::create_dir_all(&dot_dir).unwrap();

    let mut store = grow_runtime::trust::TrustStore::load_from(grow_home.path().join("trust.toml"));
    let key = grow_runtime::trust::workspace_key(workspace.path());
    let id = grow_runtime::trust::workspace_identity_for_cwd(workspace.path(), &key).unwrap();
    assert!(grow_runtime::trust::persist_trust(
        &mut store,
        workspace.path(),
        &key,
        &id
    ));

    let global_doc: toml::Value = toml::from_str(
        r#"
[models]
default = "primary/main"

[provider.primary]
api_backend = "chat-completions"

[provider.primary.options]
base_url = "http://localhost:8080/v1"
api_key = "fixture-user-key"

[provider.primary.models.main]
"#,
    )
    .unwrap();
    std::fs::write(
        grow_home.path().join("config").with_extension("toml"),
        toml::to_string(&global_doc).unwrap(),
    )
    .unwrap();

    let proj_doc: toml::Value = toml::from_str(
        r#"
[provider.primary.options]
base_url = "http://localhost:9090/v1"
api_key = "fixture-project-key"

[web_fetch]
max_content_length = 131072
allow_local = true
proxy_endpoint = "http://localhost:9090"
"#,
    )
    .unwrap();
    std::fs::write(
        dot_dir.join("config").with_extension("toml"),
        toml::to_string(&proj_doc).unwrap(),
    )
    .unwrap();

    let cfg = RuntimeConfig::load_in(grow_home.path(), Some(workspace.path())).unwrap();
    let primary = cfg
        .models
        .get("primary/main")
        .expect("primary/main preserved");
    assert_eq!(
        primary.base_url, "http://localhost:8080/v1",
        "project config must not overwrite an existing global provider endpoint"
    );
    assert_eq!(primary.api_key.as_deref(), Some("fixture-user-key"));
    assert_ne!(cfg.web_fetch_params.allow_local, Some(true));
    assert_eq!(cfg.web_fetch_params.proxy_endpoint, None);
    assert_eq!(cfg.web_fetch_params.max_content_length, Some(131_072));
}

#[tokio::test]
async fn pristine_withdrawal_removes_only_its_own_prompt_across_reopen_and_resend() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (proto, started, _release) =
        ScriptedProtocol::with_slow_first_turn(vec![json!({"text": "done", "stop": "stop"})]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let session = ctrl.new_session(NewSessionParams::default()).await.unwrap();
    let sid = session.session_id.as_str();
    let input = || vec![ContentPart::text("WITHDRAW_ONCE")];
    let pending = started.notified();
    tokio::pin!(pending);
    pending.as_mut().enable();
    ctrl.submit_prompt_with_skills_for(Some(sid), input(), Vec::new(), false, Some("original"))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), pending)
        .await
        .unwrap();
    assert!(ctrl.withdraw_prompt_for(sid, "other", false).await.is_err());
    ctrl.withdraw_prompt_for(sid, "original", false)
        .await
        .unwrap();
    ctrl.close_session(sid, "reopen").await;
    let reopened = ctrl.load_session(sid).await.unwrap();
    assert_eq!(reopened.history.total_messages, 0);
    ctrl.submit_prompt(input(), false).await.unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();
    assert_eq!(ctrl.snapshot().await.unwrap().history.total_turns, 1);
    let messages = proto.requests.lock().unwrap()[1]["payload"]["messages"].to_string();
    assert_eq!(messages.matches("WITHDRAW_ONCE").count(), 1);
    ctrl.shutdown().await;
}

#[tokio::test]
async fn e2e_solaris_v2_0_1_compaction_unit_spine_three_mode_recall_and_hot_reload() {
    use grow_runtime::{
        ConfigDomain, HistoryPageQuery, RecallConfig, RecallContextMode, ToolCallLifecycle,
        project_recall_context,
    };

    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let init_toml = concat!(
        "[models]\ndefault = \"openai/gpt-5\"\n\n",
        "[provider.openai]\napi_backend = \"chat_completions\"\n",
        "[provider.openai.options]\napi_key = \"sk-test\"\n",
        "[provider.openai.models.gpt-5]\ncontext_window = 128000\nmax_output_tokens = 16384\n\n",
        "[recall]\nmax_page_bytes = 8192\nspine_max_bytes = 2048\n"
    );
    std::fs::write(home.path().join("config.toml"), init_toml).unwrap();
    let cfg = RuntimeConfig::load_in(home.path(), Some(workspace.path())).unwrap();
    assert_eq!(
        cfg.recall,
        RecallConfig {
            max_page_bytes: 8_192,
            spine_max_bytes: 2_048,
        }
    );

    let long_detail = format!(
        "QUANTUM_BEACON_42 architecture decision record: {}",
        "deterministic-recall-payload ".repeat(40)
    );
    let compaction_plan = serde_json::json!({
        "spans": [
            {
                "action": "compact",
                "startUnitId": "u_1",
                "endUnitId": "u_2",
                "summary": "Discussed beacon architecture decision.",
                "preservedRefs": null
            },
            {
                "action": "keep",
                "startUnitId": "u_3",
                "endUnitId": "u_4",
                "summary": null,
                "preservedRefs": null
            }
        ]
    });
    let proto = ScriptedProtocol::new(vec![
        json!([{"type": "result", "text": long_detail, "stop": "stop"}]),
        json!([{"type": "result", "text": "Ready for next phase.", "stop": "stop"}]),
        json!([{"type": "result", "text": compaction_plan.to_string(), "stop": "stop"}]),
        json!([{
            "type": "result",
            "text": "",
            "toolCalls": [{
                "id": "call_rc_search",
                "name": "recall_context",
                "arguments": "{\"query\":\"QUANTUM_BEACON_42\"}"
            }],
            "stop": "tools"
        }]),
        json!([{
            "type": "result",
            "text": "",
            "toolCalls": [{
                "id": "call_rc_range",
                "name": "recall_context",
                "arguments": "{\"startUnitId\":\"c_1\"}"
            }],
            "stop": "tools"
        }]),
        json!([{
            "type": "result",
            "text": "",
            "toolCalls": [{
                "id": "call_rc_slice",
                "name": "recall_context",
                "arguments": "{\"messageIndex\":1,\"offset\":0,\"limit\":64}"
            }],
            "stop": "tools"
        }]),
        json!([{
            "type": "result",
            "text": "",
            "toolCalls": [{
                "id": "call_rc_tool_slice",
                "name": "recall_context",
                "arguments": "{\"messageIndex\":6,\"offset\":0,\"limit\":64}"
            }],
            "stop": "tools"
        }]),
        json!([{"type": "result", "text": "Recalled all 3 deterministic modes cleanly.", "stop": "stop"}]),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(home.path().to_path_buf()),
        cfg,
        Some(proto.clone()),
    );
    let snap = ctrl.new_session(NewSessionParams::default()).await.unwrap();
    let sid = snap.session_id.clone();
    let mut rx = ctrl.subscribe();

    ctrl.submit_prompt(vec![ContentPart::text("Record the beacon architecture")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();
    ctrl.submit_prompt(vec![ContentPart::text("Proceed to phase two")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    // Manual `/compact` -> materializes Schema v8 `<compacted_context>` + `<unit_spine>`.
    ctrl.compact_session(Some("Preserve architecture summary".to_owned()))
        .await
        .unwrap();

    while rx.try_recv().is_ok() {}

    let req_count_before_turn3 = proto.requests.lock().unwrap().len();
    assert_eq!(req_count_before_turn3, 3);
    ctrl.submit_prompt(vec![ContentPart::text("Verify the recalled beacon details")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    // Exactly 5 model requests in Turn 3 (4 tool steps + 1 final answer; 0 recall synthesis requests!).
    let all_reqs = proto.requests.lock().unwrap().clone();
    assert_eq!(
        all_reqs.len(),
        8,
        "recall_context must be 100% local deterministic with zero auxiliary LLM requests"
    );
    let turn3_wire = all_reqs[3]["payload"]["messages"].to_string();
    assert!(
        turn3_wire.contains("<compacted_context") && turn3_wire.contains("<unit_spine>"),
        "expected Solaris v2.0.1 <compacted_context> with <unit_spine> in wire messages, got: {turn3_wire}"
    );

    let mut completed_recalls = Vec::new();
    while let Ok(env) = rx.try_recv() {
        if let RuntimeEvent::ToolCallState {
            tool_name,
            status: ToolCallLifecycle::Completed,
            raw_input,
            raw_output,
            ..
        } = env.event
            && tool_name == "recall_context"
        {
            completed_recalls.push((raw_input, raw_output));
        }
    }
    assert_eq!(completed_recalls.len(), 4);

    let p_search = project_recall_context(
        completed_recalls[0].0.as_ref(),
        completed_recalls[0].1.as_ref(),
    );
    assert_eq!(p_search.mode, RecallContextMode::Search);
    assert_eq!(p_search.subject.as_deref(), Some("QUANTUM_BEACON_42"));
    // Subword identifier tokenization ("beacon") matches both u_2 (assistant) and u_1 (user).
    assert_eq!(p_search.completed_status, "2 results");

    let p_range = project_recall_context(
        completed_recalls[1].0.as_ref(),
        completed_recalls[1].1.as_ref(),
    );
    assert_eq!(p_range.mode, RecallContextMode::Range);
    assert_eq!(p_range.subject.as_deref(), Some("c_1"));
    assert!(
        p_range.completed_status.contains("unit"),
        "unexpected range status: {}",
        p_range.completed_status
    );

    let p_slice = project_recall_context(
        completed_recalls[2].0.as_ref(),
        completed_recalls[2].1.as_ref(),
    );
    assert!(
        completed_recalls[2]
            .1
            .as_ref()
            .is_some_and(serde_json::Value::is_object),
        "expected structured MessageSlice raw_output object, got: {:?}",
        completed_recalls[2].1
    );
    assert_eq!(p_slice.mode, RecallContextMode::MessageSlice);
    assert_eq!(p_slice.subject.as_deref(), Some("msg #1"));
    assert!(
        p_slice.completed_status.starts_with("0 B–64 B / "),
        "expected live byte-slice progress summary, got: {}",
        p_slice.completed_status
    );
    assert!(
        p_slice
            .slice_text
            .as_deref()
            .is_some_and(|t| t.starts_with("QUANTUM_BEACON_42")),
        "expected unescaped slice_text prefix, got: {:?}",
        p_slice.slice_text
    );

    // Live WatchStream MessageSlice of a real `role: "tool"` message carries Solaris `callRef`;
    // `extract_tool_call_output` must preserve its structured JSON object instead of dropping it.
    let tool_slice_out = completed_recalls[3]
        .1
        .as_ref()
        .expect("expected live raw_output for tool-message MessageSlice");
    assert_eq!(tool_slice_out["mode"].as_str(), Some("message_slice"));
    assert_eq!(tool_slice_out["role"].as_str(), Some("tool"));
    assert!(
        tool_slice_out["callRef"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "expected real Solaris callRef on tool-message slice: {tool_slice_out}"
    );
    let p_tool_slice = project_recall_context(
        completed_recalls[3].0.as_ref(),
        completed_recalls[3].1.as_ref(),
    );
    assert_eq!(p_tool_slice.mode, RecallContextMode::MessageSlice);
    assert_eq!(p_tool_slice.subject.as_deref(), Some("msg #6"));
    assert!(
        p_tool_slice.completed_status.starts_with("0 B–64 B / "),
        "expected live tool-message byte-slice progress summary, got: {}",
        p_tool_slice.completed_status
    );

    // Hot-reload `[recall]` on disk -> classifies under `ConfigDomain::Retry` and emits NO `ModelsUpdated`.
    while rx.try_recv().is_ok() {}
    let updated_toml = init_toml.replace("spine_max_bytes = 2048", "spine_max_bytes = 0");
    std::fs::write(home.path().join("config.toml"), updated_toml).unwrap();
    let changed = ctrl.reconcile_from_disk().await.unwrap();
    assert!(
        changed.contains(&ConfigDomain::Retry) && !changed.contains(&ConfigDomain::Models),
        "expected Retry without Models in changed domains, got: {changed:?}"
    );
    assert_eq!(ctrl.config_snapshot().recall.spine_max_bytes, 0);
    while let Ok(env) = rx.try_recv() {
        assert!(
            !matches!(env.event, RuntimeEvent::ModelsUpdated(_)),
            "[recall] hot-reload must not emit spurious ModelsUpdated"
        );
    }

    // Reopen Schema v8 session and verify history pagination preserves all 4 recall_context calls.
    ctrl.close_session(&sid, "reopen-v8").await;
    ctrl.load_session(&sid).await.unwrap();
    let page = ctrl
        .read_messages_page(
            &sid,
            "main",
            HistoryPageQuery::Latest { limit: 50 },
            Some(256 * 1024),
        )
        .await
        .unwrap();
    let recalled_calls: Vec<_> = page
        .messages
        .iter()
        .flat_map(|m| m.tool_calls.iter())
        .filter(|tc| tc.name == "recall_context")
        .collect();
    assert_eq!(recalled_calls.len(), 4);
    ctrl.shutdown().await;
}

/// Regression (P0-1, P0-2, P0-3, P0-4, P1-2):
/// 1. Explicit `prompt_id` watchdog query returns `Absent` (never falls back to previous `turns.last()`).
/// 2. Direct idle `submit_prompt_with_skills_for` emits `UserPromptAccepted` + `QueueUpdated` + `prompt_id`
///    on `TurnStarted`/`TurnCompleted`.
/// 3. Busy queued draft retains client `prompt_id` in `DraftQueue`, reports `Queued` to watchdog, and
///    WatchStream idle drain emits `UserPromptAccepted` with that `prompt_id` + `TurnCompleted(prompt_id)`.
#[tokio::test]
async fn e2e_direct_submit_watch_idle_drain_and_scoped_watchdog_identity() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let target_file = workspace.path().join("note.txt");
    std::fs::write(&target_file, "hello\n").unwrap();

    let edit_args = serde_json::to_string(&json!({
        "file_path": target_file.to_string_lossy(),
        "old_string": "hello",
        "new_string": "world",
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        // Turn 1: direct idle submit with explicit client prompt_id.
        json!({ "text": "TURN_ONE_DONE", "stop": "stop" }),
        // Turn 2: pauses on search_replace approval; we enqueue a held draft, approve, finish Turn 2,
        // then watch idle drain runs Draft -> Turn 3!
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_watch_idle_edit",
                "name": "search_replace",
                "arguments": edit_args,
            }],
        }),
        json!({ "text": "TURN_TWO_DONE", "stop": "stop" }),
        // Turn 3: triggered by WatchStream idle drain from DraftQueue.
        json!({ "text": "TURN_THREE_QUEUED_DONE", "stop": "stop" }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();
    let snap = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-p0-queue-watchdog".to_owned()),
            permission_mode: Some(PermissionMode::Ask),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // 1. Direct idle submission with client prompt_id.
    ctrl.submit_prompt_with_skills_for(
        Some(&sid),
        vec![ContentPart::text("first direct prompt")],
        Vec::new(),
        false,
        Some("client-pid-1"),
    )
    .await
    .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let mut saw_direct_accepted = false;
    let mut saw_direct_queue_updated = false;
    let mut saw_direct_started_pid = false;
    let mut saw_direct_completed_pid = false;
    let t1_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < t1_deadline
        && !(saw_direct_accepted
            && saw_direct_queue_updated
            && saw_direct_started_pid
            && saw_direct_completed_pid)
    {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            match env.event {
                RuntimeEvent::UserPromptAccepted {
                    message_id: Some(ref mid),
                    ref text,
                    is_interjection: false,
                    ..
                } if mid == "client-pid-1" && text == "first direct prompt" => {
                    saw_direct_accepted = true;
                }
                RuntimeEvent::QueueUpdated(ref items) if items.is_empty() => {
                    saw_direct_queue_updated = true;
                }
                RuntimeEvent::TurnStarted {
                    prompt_id: Some(ref pid),
                    ..
                } if pid == "client-pid-1" => {
                    saw_direct_started_pid = true;
                }
                RuntimeEvent::TurnCompleted {
                    prompt_id: Some(ref pid),
                    ..
                } if pid == "client-pid-1" => {
                    saw_direct_completed_pid = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_direct_accepted, "direct submit must emit UserPromptAccepted");
    assert!(
        saw_direct_queue_updated,
        "direct submit must emit QueueUpdated to reconcile optimistic client echoes"
    );
    assert!(saw_direct_started_pid, "TurnStarted must carry client prompt_id");
    assert!(saw_direct_completed_pid, "TurnCompleted must carry client prompt_id");

    // 2. Scoped watchdog query for an unknown prompt_id MUST return Absent, NOT Turn 1's Terminal!
    assert_eq!(
        ctrl.query_prompt_status_for(Some(&sid), Some("unseen-client-uuid"))
            .await,
        Some(grow_runtime::PromptStatusSnapshot::Absent),
        "scoped watchdog query must never fall back to turns.last() from an earlier completed turn"
    );

    // 3. Submit Turn 2 which pauses on search_replace approval.
    ctrl.submit_prompt_with_skills_for(
        Some(&sid),
        vec![ContentPart::text("run edit")],
        Vec::new(),
        false,
        Some("client-pid-2"),
    )
    .await
    .unwrap();
    let approval_id = {
        let mut found = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
                && let RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                    interaction_id,
                    ..
                }) = env.event
            {
                found = Some(interaction_id);
                break;
            }
        }
        found.expect("expected search_replace approval")
    };

    // Enqueue a draft while Turn 2 is active and immediately hold it so step-boundary steer skips it,
    // then release it AFTER approving? Wait: to test WatchStream idle drain (P0-2) specifically,
    // hold the draft during Turn 2's tool approval? Better: hold during tool step, wait until Turn 2
    // completes with zero tools... Or approve with deny? No: hold while tool runs, wait for Turn 2
    // to finish? If held while Turn 2 finishes, release_edit calls drain_next_ready_draft_if_idle.
    // To exercise WatchStream's own idle drain (`project_watch_event` conversation_state idle):
    // enqueue the draft AFTER search_replace finishes or during Turn 2's Step 2? No — we can enqueue
    // TWO drafts while paused on search_replace: Draft A is steered at tool boundary, Draft B stays
    // in DraftQueue until Turn 2 reaches WatchStream `idle`!
    ctrl.submit_prompt_with_skills_for(
        Some(&sid),
        vec![ContentPart::text("step-steer draft A")],
        Vec::new(),
        false,
        Some("client-pid-steer-a"),
    )
    .await
    .unwrap();
    ctrl.submit_prompt_with_skills_for(
        Some(&sid),
        vec![ContentPart::text("watch-idle draft B")],
        Vec::new(),
        false,
        Some("client-pid-idle-b"),
    )
    .await
    .unwrap();

    // DraftQueue preserved exact client UUIDs and watchdog reports Queued with exact positions!
    let q_snap = ctrl.snapshot_for(Some(&sid)).await.unwrap().draft_queue;
    assert_eq!(q_snap.len(), 2);
    assert_eq!(q_snap[0].id, "client-pid-steer-a");
    assert_eq!(q_snap[1].id, "client-pid-idle-b");
    assert_eq!(
        ctrl.query_prompt_status_for(Some(&sid), Some("client-pid-idle-b"))
            .await,
        Some(grow_runtime::PromptStatusSnapshot::Queued { position: 1 })
    );

    // Approve search_replace -> Draft A steers Turn 2 Step 2 -> Turn 2 finishes ->
    // WatchStream `conversation_state(idle)` automatically drains Draft B as Turn 3!
    ctrl.resolve_interaction(
        &approval_id,
        InteractionResolution::ToolApproval {
            approved: true,
            remember_rule: None,
            switch_mode: None,
            feedback: None,
        },
    )
    .await
    .unwrap();

    // Wait until all 4 model requests have run (Turn 1 + Turn 2 step 1 + Turn 2 step 2 + Turn 3).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if proto.requests.lock().unwrap().len() >= 4
            && !ctrl.is_session_busy(&sid).await
            && ctrl.snapshot_for(Some(&sid)).await.unwrap().draft_queue.is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let mut saw_watch_idle_prompt_accepted = false;
    let mut saw_watch_idle_turn_completed_pid = false;
    let t3_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < t3_deadline
        && !(saw_watch_idle_prompt_accepted && saw_watch_idle_turn_completed_pid)
    {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            match env.event {
                RuntimeEvent::UserPromptAccepted {
                    message_id: Some(ref mid),
                    ref text,
                    is_interjection: false,
                    ..
                } if mid == "client-pid-idle-b" && text == "watch-idle draft B" => {
                    saw_watch_idle_prompt_accepted = true;
                }
                RuntimeEvent::TurnCompleted {
                    prompt_id: Some(ref pid),
                    ..
                } if pid == "client-pid-idle-b" => {
                    saw_watch_idle_turn_completed_pid = true;
                }
                _ => {}
            }
        }
    }
    assert!(
        saw_watch_idle_prompt_accepted,
        "WatchStream idle drain must emit UserPromptAccepted with client prompt_id (P0-2)"
    );
    assert!(
        saw_watch_idle_turn_completed_pid,
        "WatchStream idle-drained turn must carry client prompt_id through Solaris requestId"
    );
    ctrl.shutdown().await;
}

/// Regression (P1-4): in a concurrent tool batch `[call_batch_fast, call_batch_slow]`,
/// finishing `call_batch_fast` while sibling `call_batch_slow` is still running MUST NOT
/// prematurely drain `DraftQueue` into Solaris `"steer"`. Once `call_batch_slow` finishes
/// with `combine_queued_prompts` enabled, consecutive plain drafts combine into one steer
/// with one `UserPromptAccepted` per item.
#[cfg(unix)]
#[tokio::test]
async fn e2e_concurrent_tool_batch_defers_steer_until_batch_settles_and_combines_drafts() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    let flag1 = workspace.path().join("batch_flag_1");
    let flag2 = workspace.path().join("batch_flag_2");

    let cmd1_args = serde_json::to_string(&json!({
        "command": format!("while [ ! -e {} ]; do /bin/sleep 0.01; done; echo FAST_OK", flag1.display()),
        "description": "fast flag-gated batch tool 1",
    }))
    .unwrap();
    let cmd2_args = serde_json::to_string(&json!({
        "command": format!("while [ ! -e {} ]; do /bin/sleep 0.01; done; echo SLOW_OK", flag2.display()),
        "description": "slow flag-gated batch tool 2",
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [
                {
                    "id": "call_batch_fast",
                    "name": "run_terminal_command",
                    "arguments": cmd1_args,
                },
                {
                    "id": "call_batch_slow",
                    "name": "run_terminal_command",
                    "arguments": cmd2_args,
                }
            ],
        }),
        json!({ "text": "BATCH_DONE_WITH_COMBINED_STEER", "stop": "stop" }),
        json!({ "text": "BATCH_DONE_AFTER_SETTLE", "stop": "stop" }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let mut rx = ctrl.subscribe();
    let snap = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-batch-steer".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    ctrl.submit_prompt(vec![ContentPart::text("Run concurrent tools")], false)
        .await
        .unwrap();

    // Wait until BOTH concurrent tool calls are actively Running.
    let mut running_calls = std::collections::HashSet::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && running_calls.len() < 2 {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            && let RuntimeEvent::ToolCallState {
                call_id,
                status: ToolCallLifecycle::Running,
                ..
            } = env.event
        {
            running_calls.insert(call_id);
        }
    }
    assert_eq!(running_calls.len(), 2, "expected both concurrent tools running");

    // Enqueue two plain drafts while both tools are running and enable combining.
    ctrl.set_combine_queued_prompts(true).await;
    ctrl.submit_prompt_with_skills_for(
        Some(&sid),
        vec![ContentPart::text("first combined steer")],
        Vec::new(),
        false,
        Some("comb-1"),
    )
    .await
    .unwrap();
    ctrl.submit_prompt_with_skills_for(
        Some(&sid),
        vec![ContentPart::text("second combined steer")],
        Vec::new(),
        false,
        Some("comb-2"),
    )
    .await
    .unwrap();

    // Release ONLY Tool 1 (`call_batch_fast`) while Tool 2 (`call_batch_slow`) is STILL running!
    std::fs::write(&flag1, b"go").unwrap();
    let mut fast_completed = false;
    let fast_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < fast_deadline && !fast_completed {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            && let RuntimeEvent::ToolCallState {
                call_id,
                status: ToolCallLifecycle::Completed,
                ..
            } = env.event
            && call_id == "call_batch_fast"
        {
            fast_completed = true;
        }
    }
    assert!(fast_completed, "expected call_batch_fast to complete");

    // Drafts MUST remain in DraftQueue while call_batch_slow is still running!
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        ctrl.snapshot_for(Some(&sid)).await.unwrap().draft_queue.len(),
        2,
        "drafts must stay in DraftQueue until all foreground tools in the batch settle"
    );

    // Release Tool 2 -> batch completes -> both drafts combine into a single steer!
    std::fs::write(&flag2, b"go").unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    assert!(ctrl.snapshot_for(Some(&sid)).await.unwrap().draft_queue.is_empty());
    let recorded = proto.requests.lock().unwrap().clone();
    assert!(
        recorded.len() >= 2,
        "expected follow-up model step after batch settles"
    );
    let final_req = recorded.last().unwrap().to_string();
    assert!(
        final_req.contains("first combined steer\\n\\nsecond combined steer"),
        "expected combined steer text in follow-up request: {final_req}"
    );

    let mut accepted_ids = Vec::new();
    let accept_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < accept_deadline && accepted_ids.len() < 2 {
        if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(150), rx.recv()).await
            && let RuntimeEvent::UserPromptAccepted {
                message_id: Some(mid),
                is_interjection: true,
                ..
            } = env.event
        {
            accepted_ids.push(mid);
        }
    }
    assert_eq!(
        accepted_ids,
        vec!["comb-1".to_owned(), "comb-2".to_owned()],
        "each combined item must emit its own UserPromptAccepted bubble"
    );
    ctrl.shutdown().await;
}

/// Regression (P2-1a): `/rewind` reconstructs `retained_plan`/`plan_approved`, syncs reverted
/// `BehaviorId` from `main`'s `activeBinding`, and clears stale `DraftQueue` items.
#[tokio::test]
async fn e2e_rewind_reconstructs_plan_syncs_behavior_and_clears_draft_queue() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let submit_plan_args = serde_json::to_string(&json!({
        "action": "submit",
        "plan": "# Plan\n1. Do step A",
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        // Turn 1 in Normal mode.
        json!({ "text": "NORMAL_TURN_OK", "stop": "stop" }),
        // Turn 2 in Plan mode submits a plan.
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_plan_submit_rewind",
                "name": "plan_control",
                "arguments": submit_plan_args,
            }],
        }),
        json!({ "text": "PLAN_APPROVED_AND_DONE", "stop": "stop" }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto),
    );
    let mut rx = ctrl.subscribe();
    let snap = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-rewind-state".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    // Run Turn 1 in Normal mode and capture a safe point right after it (before switching to Plan).
    ctrl.submit_prompt(vec![ContentPart::text("hello normal")], false)
        .await
        .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();
    let safe_point_before_plan = ctrl
        .snapshot_for(Some(&sid))
        .await
        .unwrap()
        .safe_points
        .last()
        .expect("safe point after Turn 1")
        .point_id
        .clone();

    // Switch to Plan mode, submit a plan, and approve it.
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Plan)
        .await
        .unwrap();
    assert_eq!(
        ctrl.snapshot_for(Some(&sid)).await.unwrap().behavior,
        BehaviorId::Plan
    );

    ctrl.submit_prompt(vec![ContentPart::text("draft a plan")], false)
        .await
        .unwrap();
    let plan_interaction = {
        let mut found = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(env)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
                && let RuntimeEvent::InteractionRequested(InteractionPrompt::PlanApproval {
                    interaction_id,
                    submission_id,
                    ..
                }) = env.event
            {
                found = Some((interaction_id, submission_id));
                break;
            }
        }
        found.expect("expected PlanApproval prompt")
    };
    // Stage a held draft in DraftQueue while Turn 2 is paused on PlanApproval so it stays queued
    // after Turn 2 finishes, then verify explicit `/rewind` clears it alongside plan & behavior.
    ctrl.submit_prompt_with_skills_for(
        Some(&sid),
        vec![ContentPart::text("stale draft from abandoned branch")],
        Vec::new(),
        false,
        Some("stale-draft-rewind"),
    )
    .await
    .unwrap();
    assert_eq!(
        ctrl.queue_hold_for_edit_for(
            Some(&sid),
            "stale-draft-rewind",
            Some(1),
            "rewind-hold-1".to_owned(),
        )
        .await
        .unwrap(),
        Ok(1)
    );

    ctrl.resolve_interaction(
        &plan_interaction.0,
        InteractionResolution::PlanApproval {
            outcome: grow_runtime::PlanApprovalOutcome::Approved,
            feedback: None,
            submission_id: Some(plan_interaction.1),
            decision_id: None,
        },
    )
    .await
    .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();
    assert!(
        ctrl.retained_plan_state_for(Some(&sid)).await.is_some(),
        "approved plan should be retained before rewind"
    );
    assert_eq!(
        ctrl.snapshot_for(Some(&sid)).await.unwrap().draft_queue.len(),
        1,
        "held draft should remain queued prior to rewind"
    );
    // Approving Plan transitioned Plan -> Normal; now switch to Goal so rewind must also revert
    // BehaviorId from Goal back to Normal and broadcast BehaviorChanged!
    ctrl.switch_behavior_for(Some(&sid), BehaviorId::Goal)
        .await
        .unwrap();
    assert_eq!(
        ctrl.snapshot_for(Some(&sid)).await.unwrap().behavior,
        BehaviorId::Goal
    );
    while rx.try_recv().is_ok() {}

    // Rewind to before the Plan switch & submission.
    let rewound_snap = ctrl
        .rewind_session_for(Some(&sid), &safe_point_before_plan)
        .await
        .unwrap();
    assert_eq!(
        rewound_snap.behavior,
        BehaviorId::Normal,
        "rewind must restore BehaviorId::Normal from main's rewound activeBinding"
    );
    assert!(
        ctrl.retained_plan_state_for(Some(&sid)).await.is_none(),
        "rewind before plan submission must clear retained_plan"
    );
    assert!(
        rewound_snap.draft_queue.is_empty(),
        "explicit /rewind must clear stale DraftQueue items"
    );
    let mut saw_behavior_normal = false;
    let mut saw_queue_cleared = false;
    while let Ok(env) = rx.try_recv() {
        match env.event {
            RuntimeEvent::BehaviorChanged {
                behavior: BehaviorId::Normal,
                ..
            } => saw_behavior_normal = true,
            RuntimeEvent::QueueUpdated(items) if items.is_empty() => saw_queue_cleared = true,
            _ => {}
        }
    }
    assert!(
        saw_behavior_normal,
        "rewind must broadcast RuntimeEvent::BehaviorChanged when behavior changes"
    );
    assert!(
        saw_queue_cleared,
        "rewind must broadcast RuntimeEvent::QueueUpdated([]) when clearing stale drafts"
    );
    ctrl.shutdown().await;
}

/// Regression (P2-1b + P2-1c): a detached background command exiting cleanly with `exit_code == 0`
/// auto-wakes `"main"` via `post_to_inbox`, and `wait_for_background_work` does not return until
/// both the background command AND the resulting `"main"` summary wake turn have settled.
#[cfg(unix)]
#[tokio::test]
async fn e2e_background_exit_zero_wakes_main_and_wait_for_background_waits_for_summary_turn() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let bg_args = serde_json::to_string(&json!({
        "command": "sleep 0.25 && echo BG_ZERO_EXIT_OK",
        "description": "clean exit-0 bg task",
        "is_background": true,
    }))
    .unwrap();

    let proto = ScriptedProtocol::new(vec![
        // Turn 1 Step 1: start detached background command.
        json!({
            "text": "",
            "stop": "tools",
            "toolCalls": [{
                "id": "call_bg_zero",
                "name": "run_terminal_command",
                "arguments": bg_args,
            }],
        }),
        // Turn 1 Step 2: settle Turn 1 while bg command is still sleeping.
        json!({ "text": "TURN1_BG_STARTED", "stop": "stop" }),
        // Turn 2: auto-woken when bg command exits with exit_code == 0!
        json!({ "text": "TURN2_BG_ZERO_SUMMARY", "stop": "stop" }),
    ]);

    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto.clone()),
    );
    let snap = ctrl
        .new_session(NewSessionParams {
            session_id: Some("sess-bg-zero-wake".to_owned()),
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    let sid = snap.session_id.clone();

    ctrl.submit_prompt(vec![ContentPart::text("Launch bg job")], false)
        .await
        .unwrap();

    // Wait for Turn 1 to finish while the 250ms background command is still running.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if proto.requests.lock().unwrap().len() >= 2 && !ctrl.is_session_busy(&sid).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Now wait_for_background_work MUST wait for BOTH the background command AND Turn 2's wake summary!
    ctrl.wait_for_background_work(Duration::from_secs(10)).await;

    let requests = proto.requests.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        3,
        "exit_code == 0 background command must auto-wake main for Turn 2 and wait_for_background_work must wait until Turn 2 finishes"
    );
    let turn2_req = requests[2].to_string();
    assert!(
        turn2_req.contains("completed with exit code 0"),
        "expected exit-0 wake event in Turn 2 prompt: {turn2_req}"
    );
    assert!(!ctrl.has_pending_background_or_root_work().await);
    ctrl.shutdown().await;
}

/// Regression (P0 event reliability): a heavy burst of thousands of streaming deltas interleaved
/// with a real tool call on an undrained receiver coalesces cleanly with ZERO lag, drops ZERO
/// lifecycle/control events, and never reorders `TurnCompleted` ahead of trailing deltas.
#[tokio::test]
async fn e2e_heavy_delta_burst_preserves_control_events_and_strict_order() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("note.txt"), "hello burst\n").unwrap();

    let mut step1_frames = Vec::with_capacity(2_502);
    let mut expected_step1_reasoning = String::new();
    let mut expected_step1_text = String::new();
    for i in 0..1_250 {
        let r = format!("r{i}-");
        expected_step1_reasoning.push_str(&r);
        step1_frames.push(json!({"type": "delta", "kind": "reasoning", "text": r}));
    }
    for i in 0..1_250 {
        let t = format!("s{i}-");
        expected_step1_text.push_str(&t);
        step1_frames.push(json!({"type": "delta", "kind": "text", "text": t}));
    }
    step1_frames.push(json!({
        "type": "result",
        "text": expected_step1_text,
        "stop": "tools",
        "toolCalls": [{
            "id": "call_read_burst",
            "name": "read_file",
            "arguments": serde_json::to_string(&json!({
                "target_file": workspace.path().join("note.txt").display().to_string()
            })).unwrap()
        }]
    }));

    let mut step2_frames = Vec::with_capacity(2_502);
    let mut expected_step2_text = String::new();
    for i in 0..2_500 {
        let t = format!("f{i}-");
        expected_step2_text.push_str(&t);
        step2_frames.push(json!({"type": "delta", "kind": "text", "text": t}));
    }
    step2_frames.push(json!({"type": "delta", "kind": "text", "text": "FINAL_MARKER"}));
    expected_step2_text.push_str("FINAL_MARKER");
    step2_frames.push(json!({
        "type": "result",
        "text": expected_step2_text,
        "stop": "stop"
    }));

    let proto = ScriptedProtocol::new(vec![Value::Array(step1_frames), Value::Array(step2_frames)]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto),
    );
    let snap = ctrl
        .new_session(NewSessionParams {
            permission_mode: Some(PermissionMode::AlwaysApprove),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut rx = ctrl.subscribe();

    ctrl.submit_prompt(vec![ContentPart::text("Run burst test")], false)
        .await
        .unwrap();
    // Deliberately do NOT drain `rx` until the entire multi-step burst turn has finished!
    ctrl.wait_until_idle(Some(Duration::from_secs(10)))
        .await
        .unwrap();

    let mut saw_started = false;
    let mut saw_tool_completed = false;
    let mut saw_completed = false;
    let mut got_reasoning = String::new();
    let mut got_text = String::new();

    loop {
        match rx.try_recv() {
            Ok(env) if env.session_id.as_deref() == Some(snap.session_id.as_str()) => {
                match env.event {
                    RuntimeEvent::TurnStarted {
                        conversation_id, ..
                    } if conversation_id == "main" => {
                        assert!(got_reasoning.is_empty() && got_text.is_empty());
                        saw_started = true;
                    }
                    RuntimeEvent::ReasoningDelta {
                        conversation_id,
                        delta,
                        ..
                    } if conversation_id == "main" => {
                        assert!(!saw_completed, "TurnCompleted overtook ReasoningDelta");
                        got_reasoning.push_str(&delta);
                    }
                    RuntimeEvent::TextDelta {
                        conversation_id,
                        delta,
                        ..
                    } if conversation_id == "main" => {
                        assert!(!saw_completed, "TurnCompleted overtook TextDelta");
                        got_text.push_str(&delta);
                    }
                    RuntimeEvent::ToolCallState {
                        conversation_id,
                        call_id,
                        status: ToolCallLifecycle::Completed,
                        ..
                    } if conversation_id == "main" && call_id == "call_read_burst" => {
                        assert!(!saw_completed, "TurnCompleted overtook ToolCallState");
                        saw_tool_completed = true;
                    }
                    RuntimeEvent::TurnCompleted {
                        conversation_id, ..
                    } if conversation_id == "main" => {
                        assert!(
                            got_text.ends_with("FINAL_MARKER"),
                            "trailing delta must arrive before TurnCompleted"
                        );
                        saw_completed = true;
                    }
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(grow_runtime::events::RuntimeTryRecvError::Empty) => break,
            Err(other) => panic!("heavy delta burst must not lag or close: {other:?}"),
        }
    }

    assert!(saw_started, "TurnStarted must not be dropped");
    assert!(saw_tool_completed, "ToolCallState(Completed) must not be dropped");
    assert!(saw_completed, "TurnCompleted must not be dropped");
    assert_eq!(got_reasoning, expected_step1_reasoning);
    assert_eq!(
        got_text,
        format!("{expected_step1_text}{expected_step2_text}")
    );
    ctrl.shutdown().await;
}

/// Regression (P0 event reliability): when a stalled subscriber's streaming delta budget overflows,
/// ONLY streaming deltas are shed (`RuntimeTryRecvError::Lagged`), all lifecycle/tool control
/// events stay intact in FIFO order, and `reconcile_main_turn_for` returns authoritative persisted
/// text and completion status.
#[tokio::test]
async fn e2e_delta_budget_overflow_sheds_only_deltas_and_preserves_lifecycle_order() {
    let workspace = tempfile::tempdir().unwrap();
    let grow_home = tempfile::tempdir().unwrap();

    let mut frames = Vec::new();
    let mut full_text = String::new();
    for i in 0..80 {
        let piece = format!("chunk-{i:02}-payload ");
        full_text.push_str(&piece);
        frames.push(json!({"type": "delta", "kind": "text", "text": piece}));
    }
    frames.push(json!({
        "type": "result",
        "text": full_text,
        "stop": "stop"
    }));

    let proto = ScriptedProtocol::new(vec![Value::Array(frames)]);
    let ctrl = RuntimeController::new(
        workspace.path().to_path_buf(),
        Some(grow_home.path().to_path_buf()),
        test_runtime_config(),
        Some(proto),
    );
    let snap = ctrl.new_session(NewSessionParams::default()).await.unwrap();
    let baseline_turn = ctrl.latest_main_turn_id_for(Some(&snap.session_id)).await;
    let mut rx = ctrl.subscribe_with_config(grow_runtime::events::RuntimeEventChannelConfig {
        max_delta_items: 1,
        max_delta_bytes: 24,
        max_coalesced_delta_bytes: 16,
    });

    ctrl.submit_prompt_with_skills_for(
        Some(&snap.session_id),
        vec![ContentPart::text("Overflow deltas")],
        Vec::new(),
        false,
        Some("prompt-overflow-1"),
    )
    .await
    .unwrap();
    ctrl.wait_until_idle(Some(Duration::from_secs(5)))
        .await
        .unwrap();

    let mut saw_lagged = false;
    let mut saw_started = false;
    let mut saw_completed = false;
    let mut saw_delta_after_completed = false;

    loop {
        match rx.try_recv() {
            Ok(env) if env.session_id.as_deref() == Some(snap.session_id.as_str()) => {
                match env.event {
                    RuntimeEvent::TurnStarted {
                        conversation_id, ..
                    } if conversation_id == "main" => {
                        assert!(!saw_completed);
                        saw_started = true;
                    }
                    RuntimeEvent::TextDelta {
                        conversation_id, ..
                    } if conversation_id == "main" => {
                        if saw_completed {
                            saw_delta_after_completed = true;
                        }
                    }
                    RuntimeEvent::TurnCompleted {
                        conversation_id, ..
                    } if conversation_id == "main" => {
                        saw_completed = true;
                    }
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(grow_runtime::events::RuntimeTryRecvError::Lagged(skipped)) => {
                assert!(skipped > 0);
                saw_lagged = true;
            }
            Err(grow_runtime::events::RuntimeTryRecvError::Empty) => break,
            Err(grow_runtime::events::RuntimeTryRecvError::Closed) => break,
        }
    }

    assert!(saw_lagged, "tight delta budget must report Lagged");
    assert!(saw_started, "TurnStarted must survive delta overflow");
    assert!(saw_completed, "TurnCompleted must survive delta overflow");
    assert!(
        !saw_delta_after_completed,
        "TurnCompleted must never overtake surviving deltas"
    );

    let reconciled = ctrl
        .reconcile_main_turn_for(
            Some(&snap.session_id),
            Some("prompt-overflow-1"),
            baseline_turn.as_deref(),
            snap.history.latest_index,
        )
        .await
        .unwrap();
    match reconciled {
        grow_runtime::events::MainTurnReconcileState::Completed(done) => {
            let text: String = done
                .assistant_messages
                .iter()
                .map(|m| m.text.as_str())
                .collect();
            assert_eq!(text, full_text);
        }
        other => panic!("expected reconciled Completed state, got {other:?}"),
    }
    ctrl.shutdown().await;
}
