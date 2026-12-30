//! In-process, terminal-free contract tests exercising the real cross-layer loop:
//! `AppView ↔ dispatch ↔ effects::execute ↔ RuntimeController ↔ Mock Solaris Protocol ↔ WatchStream ↔ runtime_handler`.
//!
//! Default-enabled (not `#[ignore]`): runs on every `cargo test -p pager`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use crossterm::event::{KeyCode, KeyModifiers};
use grow_runtime::{
    BehaviorId, PermissionMode, ProviderProtocol, ReasoningEffort, ResolvedModelEntry,
    RuntimeConfig, RuntimeEvent, RuntimeEventEnvelope,
};
use indexmap::IndexMap;
use pager::app::actions::Action;
use pager::contract_harness::ContractHarness;
use pager::views::rewind::RewindPhase;
use serde_json::{Value, json};
use solaris_agent::{ModelStream, Protocol};
use tokio::sync::Notify;

const TIMEOUT: Duration = Duration::from_secs(5);

enum ScriptedStep {
    /// Emit all frames immediately (`Value::Array` of raw frames or a single result object).
    Complete(Value),
    /// Notify `started`, wait for `release` (cancelable on abort), then emit `response`.
    HoldBeforeStream {
        started: Arc<Notify>,
        release: Arc<Notify>,
        response: Value,
    },
    /// Emit `initial_frames`, notify `started`, then wait for `release` (or hang forever
    /// until Solaris aborts the request when `release` is `None`), then emit `tail`.
    StreamThenHold {
        initial_frames: Vec<Value>,
        started: Arc<Notify>,
        release: Option<Arc<Notify>>,
        tail: Vec<Value>,
    },
}

struct ScriptedProtocol {
    steps: Mutex<VecDeque<ScriptedStep>>,
    requests: Mutex<Vec<Value>>,
}

impl ScriptedProtocol {
    fn new(steps: Vec<ScriptedStep>) -> Arc<Self> {
        Arc::new(Self {
            steps: Mutex::new(steps.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn push_step(&self, step: ScriptedStep) {
        self.steps.lock().unwrap().push_back(step);
    }

    fn recorded_requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

fn expand_result_value(mut ev: Value) -> Vec<solaris_agent::Result<Value>> {
    if let Value::Array(frames) = ev {
        return frames.into_iter().map(Ok).collect();
    }
    if ev.get("type").is_none() {
        ev["type"] = json!("result");
    }
    if ev.get("usage").is_none() {
        ev["usage"] = json!({"input": 20, "output": 10});
    }
    let mut items = Vec::new();
    if let Some(thinking) = ev.get("thinking").and_then(Value::as_str)
        && !thinking.is_empty()
    {
        items.push(Ok(json!({
            "type": "delta",
            "kind": "reasoning",
            "text": thinking,
        })));
    }
    if let Some(txt) = ev.get("text").and_then(Value::as_str)
        && !txt.is_empty()
    {
        items.push(Ok(json!({
            "type": "delta",
            "kind": "text",
            "text": txt,
        })));
    }
    items.push(Ok(ev));
    items
}

fn intercept_background_sideband(serialized: &str) -> Option<ModelStream> {
    if serialized.contains("generating the session title") {
        let txt = r#"{"session_title":"Contract test session"}"#;
        return Some(Box::pin(futures::stream::iter(vec![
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
        let txt = r#"{"task_title":"Contract child task"}"#;
        return Some(Box::pin(futures::stream::iter(vec![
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
        let txt = "Recap ok.";
        return Some(Box::pin(futures::stream::iter(vec![
            Ok(json!({"type": "delta", "kind": "text", "text": txt})),
            Ok(json!({
                "type": "result",
                "text": txt,
                "stop": "stop",
                "usage": {"input": 0, "output": 0}
            })),
        ])));
    }
    if serialized.contains("suggest one short, concrete follow-up user prompt") {
        return Some(Box::pin(futures::stream::iter(vec![Ok(json!({
            "type": "result",
            "text": "",
            "stop": "stop",
            "usage": {"input": 0, "output": 0}
        }))])));
    }
    None
}

#[async_trait]
impl Protocol for ScriptedProtocol {
    async fn stream(&self, request: Value) -> solaris_agent::Result<ModelStream> {
        let serialized = request.to_string();
        if let Some(stream) = intercept_background_sideband(&serialized) {
            return Ok(stream);
        }

        {
            self.requests.lock().unwrap().push(request);
        }

        let step = {
            self.steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| ScriptedStep::Complete(json!({"text": "done", "stop": "stop"})))
        };

        match step {
            ScriptedStep::Complete(ev) => {
                Ok(Box::pin(futures::stream::iter(expand_result_value(ev))))
            }
            ScriptedStep::HoldBeforeStream {
                started,
                release,
                response,
            } => {
                enum HoldState {
                    Wait(Arc<Notify>, Arc<Notify>, Value),
                    Yield(VecDeque<solaris_agent::Result<Value>>),
                }
                let stream = futures::stream::unfold(
                    HoldState::Wait(started, release, response),
                    |state| async move {
                        match state {
                            HoldState::Wait(started, release, response) => {
                                started.notify_waiters();
                                release.notified().await;
                                let mut items: VecDeque<_> =
                                    expand_result_value(response).into_iter().collect();
                                let first = items.pop_front()?;
                                Some((first, HoldState::Yield(items)))
                            }
                            HoldState::Yield(mut items) => {
                                let next = items.pop_front()?;
                                Some((next, HoldState::Yield(items)))
                            }
                        }
                    },
                );
                Ok(Box::pin(stream))
            }
            ScriptedStep::StreamThenHold {
                initial_frames,
                started,
                release,
                tail,
            } => {
                enum StreamState {
                    Initial(VecDeque<Value>, Arc<Notify>, Option<Arc<Notify>>, Vec<Value>),
                    Tail(VecDeque<Value>),
                }
                let stream = futures::stream::unfold(
                    StreamState::Initial(initial_frames.into_iter().collect(), started, release, tail),
                    |state| async move {
                        match state {
                            StreamState::Initial(mut initial, started, release, tail) => {
                                if let Some(frame) = initial.pop_front() {
                                    Some((
                                        Ok(frame),
                                        StreamState::Initial(initial, started, release, tail),
                                    ))
                                } else {
                                    started.notify_waiters();
                                    match release {
                                        Some(rel) => {
                                            rel.notified().await;
                                            let mut q: VecDeque<_> = tail.into_iter().collect();
                                            let first = q.pop_front()?;
                                            Some((Ok(first), StreamState::Tail(q)))
                                        }
                                        None => {
                                            futures::future::pending::<()>().await;
                                            unreachable!()
                                        }
                                    }
                                }
                            }
                            StreamState::Tail(mut q) => {
                                let next = q.pop_front()?;
                                Some((Ok(next), StreamState::Tail(q)))
                            }
                        }
                    },
                );
                Ok(Box::pin(stream))
            }
        }
    }
}

fn test_runtime_config(permission_mode: PermissionMode) -> RuntimeConfig {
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
    RuntimeConfig {
        default_model: Some("openai/gpt-5".to_owned()),
        subagent_model: Some("openai/gpt-5".to_owned()),
        classifier_model: Some("openai/gpt-5".to_owned()),
        models,
        permission_mode,
        ..RuntimeConfig::default()
    }
}

/// 1. Normal prompt submit -> streaming deltas -> `TurnCompleted` -> exactly one
/// `UserPrompt` block and one `TurnCompleted` block (no duplicates / `0.0s` ghosts),
/// plus protection against stale `TurnCompleted` while `Idle` or `TurnSubmitting`.
#[tokio::test]
async fn normal_prompt_streaming_completes_once_and_ignores_stale_terminals() {
    let proto = ScriptedProtocol::new(vec![
        ScriptedStep::Complete(json!([
            {"type": "delta", "kind": "reasoning", "text": "Checking request..."},
            {"type": "delta", "kind": "text", "text": "Hello "},
            {"type": "delta", "kind": "text", "text": "from Solaris!"},
            {
                "type": "result",
                "text": "Hello from Solaris!",
                "stop": "stop",
                "usage": {"input": 15, "output": 8}
            }
        ])),
        ScriptedStep::Complete(json!({
            "text": "Second turn reply.",
            "stop": "stop"
        })),
    ]);

    let mut h = ContractHarness::new(test_runtime_config(PermissionMode::AlwaysApprove), proto);
    let sid = h.new_session().await;

    h.dispatch(Action::SendPrompt("Say hello".into()));
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && !h.turn_completed_blocks().is_empty() && !h.has_pending_tasks()
    })
    .await;

    let prompts = h.user_prompts();
    assert_eq!(prompts.len(), 1, "expected exactly 1 UserPrompt: {prompts:?}");
    assert_eq!(prompts[0].text, "Say hello");
    assert!(!prompts[0].is_interjection);

    let replies = h.assistant_texts();
    assert_eq!(replies.len(), 1, "expected 1 assistant message: {replies:?}");
    assert!(
        replies[0].contains("Hello from Solaris!"),
        "expected streamed text in assistant reply, got: {:?}",
        replies[0]
    );

    let completed = h.turn_completed_blocks();
    assert_eq!(
        completed.len(),
        1,
        "expected exactly 1 TurnCompleted block: {completed:?}"
    );
    assert!(
        completed[0].elapsed.is_some(),
        "TurnCompleted should record elapsed duration"
    );

    // Adversarial check A: duplicate / late TurnCompleted while Idle must NOT fabricate a 0.0s ghost.
    h.inject_runtime_event(RuntimeEventEnvelope::session(
        sid.clone(),
        RuntimeEvent::TurnCompleted {
            conversation_id: "main".into(),
            turn_id: "late-stale-turn".into(),
            prompt_id: Some("late-stale-pid".into()),
            usage: grow_runtime::types::PromptUsage::default(),
            structured_output: None,
        },
    ));
    assert!(h.is_idle());
    assert_eq!(
        h.turn_completed_blocks().len(),
        1,
        "stale TurnCompleted while Idle must not append a ghost marker"
    );

    // Adversarial check B: unrelated TurnCompleted during TurnSubmitting must NOT kill the new turn.
    h.dispatch(Action::SendPrompt("Second question".into()));
    assert!(h.is_turn_submitting());
    h.inject_runtime_event(RuntimeEventEnvelope::session(
        sid,
        RuntimeEvent::TurnCompleted {
            conversation_id: "main".into(),
            turn_id: "prior-unrelated-turn".into(),
            prompt_id: Some("prior-unrelated-pid".into()),
            usage: grow_runtime::types::PromptUsage::default(),
            structured_output: None,
        },
    ));
    assert!(
        h.is_turn_submitting(),
        "unrelated TurnCompleted must not prematurely settle TurnSubmitting"
    );

    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 2 && !h.has_pending_tasks()
    })
    .await;
    assert_eq!(h.user_prompts().len(), 2);
    assert_eq!(h.user_prompts()[1].text, "Second question");
    assert!(h.assistant_texts().last().unwrap().contains("Second turn reply."));

    h.shutdown().await;
}

/// 2. Busy-turn server-authoritative queueing -> `QueueUpdated` confirms & retires
/// optimistic echo -> turn ends -> queued prompt drains automatically via WatchStream ->
/// `UserPromptAccepted` renders user bubble once -> queue empty when idle -> subsequent
/// idle prompt runs normally (no optimistic echo trap).
#[tokio::test]
async fn busy_turn_server_queue_drains_on_idle_and_next_idle_submit_succeeds() {
    let t1_started = Arc::new(Notify::new());
    let t1_release = Arc::new(Notify::new());

    let proto = ScriptedProtocol::new(vec![
        ScriptedStep::HoldBeforeStream {
            started: Arc::clone(&t1_started),
            release: Arc::clone(&t1_release),
            response: json!({"text": "Turn 1 finished.", "stop": "stop"}),
        },
        ScriptedStep::Complete(json!({
            "text": "Turn 2 answered queued follow-up.",
            "stop": "stop"
        })),
        ScriptedStep::Complete(json!({
            "text": "Turn 3 idle follow-up succeeded.",
            "stop": "stop"
        })),
    ]);

    let mut h = ContractHarness::new(test_runtime_config(PermissionMode::AlwaysApprove), proto);
    let sid = h.new_session().await;

    // Start Turn 1 and wait until Solaris reaches our mock model stream.
    h.dispatch(Action::SendPrompt("First prompt".into()));
    let started_fut = t1_started.notified();
    tokio::pin!(started_fut);
    let mut model_started = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !model_started || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline, "Turn 1 did not start");
        tokio::select! {
            _ = &mut started_fut, if !model_started => model_started = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    // Submit second prompt while Turn 1 is active -> queues on server DraftQueue.
    h.dispatch(Action::SendPrompt("Queued follow-up".into()));
    h.pump_until(TIMEOUT, |h| {
        h.recorded_events()
            .iter()
            .any(|e| matches!(&e.event, RuntimeEvent::QueueUpdated(items) if items.len() == 1))
    })
    .await;
    assert_eq!(h.queue_pane_len(), 1);
    let snap = h.runtime().snapshot_for(Some(&sid)).await.unwrap();
    assert_eq!(snap.draft_queue.len(), 1);
    assert_eq!(snap.draft_queue[0].text, "Queued follow-up");

    // Release Turn 1 -> WatchStream idle boundary automatically drains Turn 2.
    t1_release.notify_waiters();
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 2 && !h.has_pending_tasks()
    })
    .await;

    let prompts = h.user_prompts();
    assert_eq!(
        prompts.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
        vec!["First prompt", "Queued follow-up"],
        "each prompt must render exactly once in order: {prompts:?}"
    );
    assert_eq!(h.queue_pane_len(), 0, "QueuePane must be empty when idle");
    assert!(
        h.runtime().snapshot_for(Some(&sid)).await.unwrap().draft_queue.is_empty(),
        "server DraftQueue must be empty after idle drain"
    );

    // Subsequent idle prompt must take normal foreground submission, not loop on stale echo.
    h.dispatch(Action::SendPrompt("Third idle prompt".into()));
    assert!(h.is_turn_submitting());
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 3 && !h.has_pending_tasks()
    })
    .await;
    assert_eq!(
        h.user_prompts().iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
        vec!["First prompt", "Queued follow-up", "Third idle prompt"]
    );
    assert_eq!(h.queue_pane_len(), 0);

    h.shutdown().await;
}

/// 3. QueuePane Hold -> Edit -> Save (preserving `DraftQueueItem.version` across Hold/Release
/// and advancing on Save), Hold -> Cancel/Release, and stale `expected_version` rejection,
/// through real `effects::execute` and real `DraftQueue`.
#[tokio::test]
async fn queue_pane_hold_edit_save_cancel_release_and_stale_version() {
    let t1_started = Arc::new(Notify::new());
    let t1_release = Arc::new(Notify::new());

    let proto = ScriptedProtocol::new(vec![
        ScriptedStep::HoldBeforeStream {
            started: Arc::clone(&t1_started),
            release: Arc::clone(&t1_release),
            response: json!({"text": "Turn 1 complete.", "stop": "stop"}),
        },
        ScriptedStep::Complete(json!({
            "text": "Processed edited draft.",
            "stop": "stop"
        })),
    ]);

    let mut h = ContractHarness::new(
        test_runtime_config(PermissionMode::AlwaysApprove),
        Arc::clone(&proto) as Arc<dyn Protocol>,
    );
    let sid = h.new_session().await;

    h.dispatch(Action::SendPrompt("Hold turn 1".into()));
    let started_fut = t1_started.notified();
    tokio::pin!(started_fut);
    let mut model_started = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !model_started || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline, "Turn 1 did not start");
        tokio::select! {
            _ = &mut started_fut, if !model_started => model_started = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    // Queue a prompt while Turn 1 is active and wait for authoritative confirmation.
    h.dispatch(Action::SendPrompt("original queued text".into()));
    h.pump_until(TIMEOUT, |h| {
        h.recorded_events()
            .iter()
            .any(|e| matches!(&e.event, RuntimeEvent::QueueUpdated(items) if items.len() == 1))
    })
    .await;

    // Part A: QueuePane focus -> 'e' -> real Effect::QueueHoldEdit -> EditingQueued.
    h.focus_queue_pane();
    h.press_key(KeyCode::Char('e'), KeyModifiers::NONE);
    h.pump_until(TIMEOUT, |h| h.is_editing_queued() && !h.has_pending_tasks())
        .await;
    assert_eq!(h.composer_text(), "original queued text");

    let held_snap = h.runtime().snapshot_for(Some(&sid)).await.unwrap();
    assert_eq!(held_snap.draft_queue.len(), 1);
    let item_id = held_snap.draft_queue[0].id.clone();
    assert_eq!(
        held_snap.draft_queue[0].version, 1,
        "hold_for_edit must preserve item content revision (version == 1)"
    );
    assert!(
        held_snap.draft_queue[0].held_by_edit_id.is_some(),
        "DraftQueue item must be held on backend"
    );

    // Edit text and press Enter -> Action::QueueEditShared -> Effect::QueueEdit -> Save.
    h.set_composer_text("updated queued text");
    h.press_key(KeyCode::Enter, KeyModifiers::NONE);
    h.pump_until(TIMEOUT, |h| {
        !h.is_editing_queued()
            && !h.has_pending_tasks()
            && h.recorded_events().iter().any(|e| {
                matches!(
                    &e.event,
                    RuntimeEvent::QueueUpdated(items)
                        if items.len() == 1
                            && items[0].version == 2
                            && items[0].text == "updated queued text"
                )
            })
    })
    .await;

    let saved_snap = h.runtime().snapshot_for(Some(&sid)).await.unwrap();
    assert_eq!(saved_snap.draft_queue.len(), 1);
    assert_eq!(saved_snap.draft_queue[0].text, "updated queued text");
    assert_eq!(
        saved_snap.draft_queue[0].version, 2,
        "QueueEdit save must increment item content revision to 2"
    );
    assert!(
        saved_snap.draft_queue[0].held_by_edit_id.is_none(),
        "QueueEdit save must release edit hold"
    );

    // Part B: Hold again at v2 -> Esc cancels & releases hold without mutating text or version.
    h.focus_queue_pane();
    h.press_key(KeyCode::Char('e'), KeyModifiers::NONE);
    h.pump_until(TIMEOUT, |h| h.is_editing_queued() && !h.has_pending_tasks())
        .await;
    assert_eq!(h.composer_text(), "updated queued text");
    let reheld_snap = h.runtime().snapshot_for(Some(&sid)).await.unwrap();
    assert_eq!(reheld_snap.draft_queue[0].version, 2);
    assert!(reheld_snap.draft_queue[0].held_by_edit_id.is_some());

    h.set_composer_text("discarded edit text");
    h.press_key(KeyCode::Esc, KeyModifiers::NONE);
    h.pump_until(TIMEOUT, |h| !h.is_editing_queued() && !h.has_pending_tasks())
        .await;

    let released_snap = h.runtime().snapshot_for(Some(&sid)).await.unwrap();
    assert_eq!(released_snap.draft_queue.len(), 1);
    assert_eq!(released_snap.draft_queue[0].text, "updated queued text");
    assert_eq!(released_snap.draft_queue[0].version, 2);
    assert!(
        released_snap.draft_queue[0].held_by_edit_id.is_none(),
        "Esc must release edit hold via real Effect::QueueReleaseEdit"
    );

    // Part C: Stale expected_version (1 when item is at 2) is rejected cleanly.
    let stale = h
        .runtime()
        .queue_hold_for_edit_for(Some(&sid), &item_id, Some(1), "stale-edit".into())
        .await
        .unwrap();
    assert_eq!(stale, Err("version_mismatch"));

    // Release Turn 1 -> edited draft drains automatically and model receives edited text.
    t1_release.notify_waiters();
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 2 && !h.has_pending_tasks()
    })
    .await;

    let reqs = proto.recorded_requests();
    assert!(
        reqs.iter().any(|r| r.to_string().contains("updated queued text")),
        "drained turn must deliver saved text to model: {reqs:?}"
    );
    assert!(
        !reqs.iter().any(|r| r.to_string().contains("original queued text")),
        "original text must not be sent after edit save"
    );

    h.shutdown().await;
}

/// 4. Send-now interjection on queued item:
/// (A) Parked-until-confirm race (empty-composer Enter pressed BEFORE `QueueUpdated` arrives),
/// (B) Confirmed Send-now after `QueueUpdated` has arrived.
#[tokio::test]
async fn send_now_interjection_handles_parked_race_and_confirmed_queue_item() {
    let hang_1_started = Arc::new(Notify::new());
    let hang_2_started = Arc::new(Notify::new());

    let proto = ScriptedProtocol::new(vec![
        // Request 0: Turn 1 streams partial thinking, then hangs until interrupted by parked Send-Now.
        ScriptedStep::StreamThenHold {
            initial_frames: vec![json!({
                "type": "delta",
                "kind": "reasoning",
                "text": "Thinking before parked send-now..."
            })],
            started: Arc::clone(&hang_1_started),
            release: None,
            tail: Vec::new(),
        },
        // Request 1: Turn 1 post-interrupt step completes cleanly.
        ScriptedStep::Complete(json!({
            "text": "Handled parked interjection.",
            "stop": "stop"
        })),
        // Request 2: Turn 2 streams partial thinking, then hangs until interrupted by confirmed Send-Now.
        ScriptedStep::StreamThenHold {
            initial_frames: vec![json!({
                "type": "delta",
                "kind": "reasoning",
                "text": "Thinking before confirmed send-now..."
            })],
            started: Arc::clone(&hang_2_started),
            release: None,
            tail: Vec::new(),
        },
        // Request 3: Turn 2 post-interrupt step completes cleanly.
        ScriptedStep::Complete(json!({
            "text": "Handled confirmed interjection.",
            "stop": "stop"
        })),
    ]);

    let mut h = ContractHarness::new(
        test_runtime_config(PermissionMode::AlwaysApprove),
        Arc::clone(&proto) as Arc<dyn Protocol>,
    );
    let sid = h.new_session().await;

    // --- Part A: Parked Send-Now before QueueUpdated arrives ---
    h.dispatch(Action::SendPrompt("Turn 1 base task".into()));
    let h1 = hang_1_started.notified();
    tokio::pin!(h1);
    let mut started1 = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !started1 || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline, "Turn 1 did not enter thinking");
        tokio::select! {
            _ = &mut h1, if !started1 => started1 = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    // Queue a prompt during Turn 1 (optimistic echo pushed synchronously) AND IMMEDIATELY
    // press Enter on the empty composer BEFORE pumping `QueueUpdated`!
    h.dispatch(Action::SendPrompt("urgent parked steer".into()));
    assert_eq!(h.composer_text(), "");
    assert!(
        !h.recorded_events()
            .iter()
            .any(|e| matches!(&e.event, RuntimeEvent::QueueUpdated(items) if !items.is_empty())),
        "QueueUpdated must not have been processed yet when Send-Now is pressed"
    );
    h.press_key(KeyCode::Enter, KeyModifiers::NONE);

    // Pumping now runs SendPrompt -> QueueUpdated -> auto-dispatches parked Effect::QueueInterject
    // -> Solaris "interrupt" aborts request 0 and invokes request 1 with "urgent parked steer".
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 1 && !h.has_pending_tasks()
    })
    .await;

    let reqs_after_a = proto.recorded_requests();
    assert!(
        reqs_after_a.len() >= 2 && reqs_after_a[1].to_string().contains("urgent parked steer"),
        "parked Send-Now must interrupt req-0 and deliver text to req-1: {reqs_after_a:?}"
    );
    assert!(
        h.user_prompts()
            .iter()
            .any(|p| p.text == "urgent parked steer" && p.is_interjection),
        "interjected prompt must render as UserPrompt(is_interjection=true): {:?}",
        h.user_prompts()
    );
    assert_eq!(h.queue_pane_len(), 0);
    assert!(
        h.runtime().snapshot_for(Some(&sid)).await.unwrap().draft_queue.is_empty()
    );

    // --- Part B: Confirmed Send-Now after QueueUpdated arrives ---
    h.clear_recorded_events();
    h.dispatch(Action::SendPrompt("Turn 2 base task".into()));
    let h2 = hang_2_started.notified();
    tokio::pin!(h2);
    let mut started2 = false;
    let deadline2 = tokio::time::Instant::now() + TIMEOUT;
    while !started2 || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline2, "Turn 2 did not enter thinking");
        tokio::select! {
            _ = &mut h2, if !started2 => started2 = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    h.dispatch(Action::SendPrompt("confirmed steer now".into()));
    h.pump_until(TIMEOUT, |h| {
        h.recorded_events()
            .iter()
            .any(|e| matches!(&e.event, RuntimeEvent::QueueUpdated(items) if items.len() == 1))
    })
    .await;
    assert_eq!(h.queue_pane_len(), 1);

    // Now press Enter on the empty composer AFTER confirmation -> Action::QueueInterjectShared.
    h.press_key(KeyCode::Enter, KeyModifiers::NONE);
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 2 && !h.has_pending_tasks()
    })
    .await;

    let reqs_after_b = proto.recorded_requests();
    assert!(
        reqs_after_b
            .last()
            .is_some_and(|r| r.to_string().contains("confirmed steer now")),
        "confirmed Send-Now must interrupt and deliver text to next model step: {reqs_after_b:?}"
    );
    assert!(
        h.user_prompts()
            .iter()
            .any(|p| p.text == "confirmed steer now" && p.is_interjection),
        "confirmed Send-Now must render interjection bubble: {:?}",
        h.user_prompts()
    );
    assert_eq!(h.queue_pane_len(), 0);

    h.shutdown().await;
}

/// 5. Cancel / `TurnCancelled` mid-streaming turn AND early pre-stream `TurnSubmitting`
/// prompt withdrawal both return cleanly to `Idle` with no stuck queue or stale turn state.
#[tokio::test]
async fn cancel_mid_streaming_and_early_submitting_return_clean_idle() {
    let stream_started = Arc::new(Notify::new());
    let early_started = Arc::new(Notify::new());
    let early_release = Arc::new(Notify::new());

    let proto = ScriptedProtocol::new(vec![
        // Turn 1: emits visible text delta so `in_flight_prompt` clears, then hangs for mid-turn cancel.
        ScriptedStep::StreamThenHold {
            initial_frames: vec![json!({
                "type": "delta",
                "kind": "text",
                "text": "Partial streamed output before cancel..."
            })],
            started: Arc::clone(&stream_started),
            release: None,
            tail: Vec::new(),
        },
        // Turn 2: stalls BEFORE emitting any delta -> exercises early prompt withdrawal path.
        ScriptedStep::HoldBeforeStream {
            started: Arc::clone(&early_started),
            release: Arc::clone(&early_release),
            response: json!({"text": "Should never arrive", "stop": "stop"}),
        },
        // Turn 3: clean recovery turn after both cancels.
        ScriptedStep::Complete(json!({
            "text": "Clean recovery after cancel.",
            "stop": "stop"
        })),
    ]);

    let mut h = ContractHarness::new(test_runtime_config(PermissionMode::AlwaysApprove), proto);
    let sid = h.new_session().await;

    // --- Part A: Cancel mid-streaming turn ---
    h.dispatch(Action::SendPrompt("Long streaming task".into()));
    h.pump_until(TIMEOUT, |h| {
        h.is_turn_running()
            && h.assistant_texts()
                .iter()
                .any(|t| t.contains("Partial streamed output before cancel"))
    })
    .await;

    h.dispatch(Action::CancelTurn);
    h.pump_until(TIMEOUT, |h| h.is_idle() && !h.has_pending_tasks())
        .await;
    assert_eq!(
        h.turn_cancelled_count(),
        1,
        "mid-streaming cancel must emit TurnCancelled marker"
    );
    assert_eq!(h.queue_pane_len(), 0);
    assert!(
        h.runtime().snapshot_for(Some(&sid)).await.unwrap().draft_queue.is_empty()
    );

    // --- Part B: Cancel after TurnStarted but before any streaming delta (prompt withdrawal) ---
    // (Pre-checkpoint `TurnSubmitting` cancellation is covered separately by
    // `immediate_cancel_during_turn_submitting_before_checkpoint_never_submits_zombie_turn`.)
    h.dispatch(Action::SendPrompt("Withdraw me before output".into()));
    let early_fut = early_started.notified();
    tokio::pin!(early_fut);
    let mut early_hit = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !early_hit {
        assert!(tokio::time::Instant::now() < deadline, "early turn did not start");
        tokio::select! {
            _ = &mut early_fut => early_hit = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    h.dispatch(Action::CancelTurn);
    h.pump_until(TIMEOUT, |h| h.is_idle() && !h.has_pending_tasks())
        .await;
    assert_eq!(
        h.composer_text(),
        "Withdraw me before output",
        "cancelling before streaming output must restore prompt into composer"
    );

    // Clear composer and submit a fresh prompt -> completes cleanly with zero stale state.
    h.set_composer_text("");
    h.dispatch(Action::SendPrompt("Fresh prompt after cancels".into()));
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 1 && !h.has_pending_tasks()
    })
    .await;
    assert!(
        h.assistant_texts()
            .last()
            .is_some_and(|t| t.contains("Clean recovery after cancel."))
    );

    h.shutdown().await;
}

/// 6. `/rewind` round-trip through real `FetchRewindPoints` + `RewindExecute` resets
/// transcript, restores pre-branch `BehaviorId::Normal` from `Plan`, clears `DraftQueue`,
/// restores the rewound prompt text, and permits clean follow-up turns.
#[tokio::test]
async fn rewind_round_trip_resets_transcript_behavior_and_draft_queue() {
    let t3_started = Arc::new(Notify::new());
    let t3_release = Arc::new(Notify::new());

    let proto = ScriptedProtocol::new(vec![
        ScriptedStep::Complete(json!({"text": "Turn 1 reply.", "stop": "stop"})),
        ScriptedStep::Complete(json!({"text": "Turn 2 plan reply.", "stop": "stop"})),
        ScriptedStep::HoldBeforeStream {
            started: Arc::clone(&t3_started),
            release: Arc::clone(&t3_release),
            response: json!({"text": "Turn 3 should be cancelled.", "stop": "stop"}),
        },
        ScriptedStep::Complete(json!({"text": "Post-rewind fresh reply.", "stop": "stop"})),
    ]);

    let mut h = ContractHarness::new(test_runtime_config(PermissionMode::AlwaysApprove), proto);
    let sid = h.new_session().await;

    // Turn 1 in Normal behavior.
    h.dispatch(Action::SendPrompt("Turn 1 prompt".into()));
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 1 && !h.has_pending_tasks()
    })
    .await;
    assert_eq!(h.behavior(), BehaviorId::Normal);

    // Switch behavior to Plan via real Action::SetBehaviorMode -> Effect::SwitchBehavior.
    h.dispatch(Action::SetBehaviorMode(BehaviorId::Plan));
    h.pump_until(TIMEOUT, |h| {
        h.behavior() == BehaviorId::Plan && !h.has_pending_tasks()
    })
    .await;

    // Turn 2 in Plan behavior.
    h.dispatch(Action::SendPrompt("Turn 2 in plan".into()));
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 2 && !h.has_pending_tasks()
    })
    .await;

    // Start Turn 3 and queue a stale draft so we also verify explicit `/rewind` clears DraftQueue!
    h.dispatch(Action::SendPrompt("Turn 3 active".into()));
    let t3_fut = t3_started.notified();
    tokio::pin!(t3_fut);
    let mut started3 = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !started3 || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline, "Turn 3 did not start");
        tokio::select! {
            _ = &mut t3_fut, if !started3 => started3 = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }
    h.dispatch(Action::SendPrompt("stale queued draft".into()));
    h.pump_until(TIMEOUT, |h| {
        h.recorded_events()
            .iter()
            .any(|e| matches!(&e.event, RuntimeEvent::QueueUpdated(items) if items.len() == 1))
    })
    .await;
    assert_eq!(h.queue_pane_len(), 1);
    // Hold the queued draft so cancelling Turn 3 during RewindCancelOffer does not drain it
    // before RewindExecute runs; this verifies BOTH that held drafts block idle drain on cancel
    // AND that explicit /rewind clears DraftQueue cleanly.
    let stale_draft_id = h.runtime().snapshot_for(Some(&sid)).await.unwrap().draft_queue[0]
        .id
        .clone();
    assert_eq!(
        h.runtime()
            .queue_hold_for_edit_for(Some(&sid), &stale_draft_id, Some(1), "hold-rewind".into())
            .await
            .unwrap(),
        Ok(1)
    );

    // Trigger `/rewind` while busy -> CancelOffer -> RewindCancelOffer -> FetchRewindPoints(cancel_active: true).
    h.dispatch(Action::Rewind);
    assert!(matches!(h.rewind_phase(), Some(RewindPhase::CancelOffer { .. })));

    h.dispatch(Action::RewindCancelOffer);
    h.pump_until(TIMEOUT, |h| {
        h.has_rewind_points()
            && !matches!(h.rewind_phase(), Some(RewindPhase::Loading))
            && !h.has_pending_tasks()
    })
    .await;
    // Held draft must still be in DraftQueue (not drained on Turn 3 cancel) before RewindConfirm.
    assert_eq!(
        h.runtime()
            .snapshot_for(Some(&sid))
            .await
            .unwrap()
            .draft_queue
            .len(),
        1,
        "held draft must remain queued (not auto-drained) before RewindConfirm executes"
    );

    // Rewind back to prompt index 0 (before Turn 1 / Plan switch).
    h.dispatch(Action::RewindConfirm(0));
    h.pump_until(TIMEOUT, |h| {
        h.rewind_phase().is_none() && h.is_idle() && !h.has_pending_tasks()
    })
    .await;

    // Wait briefly for BehaviorChanged + QueueUpdated broadcast to settle into AppView.
    h.pump_until(TIMEOUT, |h| {
        h.behavior() == BehaviorId::Normal && h.queue_pane_len() == 0
    })
    .await;

    let snap = h.runtime().snapshot_for(Some(&sid)).await.unwrap();
    assert_eq!(
        snap.behavior,
        BehaviorId::Normal,
        "runtime behavior must revert to Normal after rewind"
    );
    assert!(
        snap.draft_queue.is_empty(),
        "explicit /rewind must clear server DraftQueue"
    );
    assert_eq!(
        snap.history.total_messages, 0,
        "timeline history must be rewound to prompt 0"
    );
    assert_eq!(
        h.composer_text(),
        "Turn 1 prompt",
        "rewound prompt text must populate composer"
    );

    // Follow-up prompt after rewind runs cleanly.
    h.set_composer_text("");
    h.dispatch(Action::SendPrompt("Post-rewind prompt".into()));
    h.pump_until(TIMEOUT, |h| {
        h.is_idle()
            && h.assistant_texts()
                .iter()
                .any(|t| t.contains("Post-rewind fresh reply."))
            && !h.has_pending_tasks()
    })
    .await;
    assert_eq!(h.user_prompts().len(), 1);
    assert_eq!(h.user_prompts()[0].text, "Post-rewind prompt");

    h.shutdown().await;
}

/// 7. `PermissionMode::Ask` tool approval round-trip through real
/// `RuntimeEvent::InteractionRequested(ToolApproval)` -> `Action::PermissionSelect`
/// -> `RuntimeController::resolve_interaction_for` -> disk mutation -> `TurnCompleted`.
#[tokio::test]
async fn tool_approval_round_trip_mutates_file_and_completes_turn() {
    let proto = ScriptedProtocol::new(Vec::new());
    let mut h = ContractHarness::new(
        test_runtime_config(PermissionMode::Ask),
        Arc::clone(&proto) as Arc<dyn Protocol>,
    );
    let target_file = h.workspace_path().join("hello.txt");
    std::fs::write(&target_file, "line1\nline2\n").unwrap();

    let edit_args = serde_json::to_string(&json!({
        "file_path": target_file.to_string_lossy(),
        "old_string": "line2",
        "new_string": "line2_approved",
    }))
    .unwrap();
    proto.push_step(ScriptedStep::Complete(json!({
        "text": "",
        "stop": "tools",
        "toolCalls": [{
            "id": "call_approve_1",
            "name": "search_replace",
            "arguments": edit_args,
        }],
    })));
    proto.push_step(ScriptedStep::Complete(json!({
        "text": "Updated hello.txt after approval.",
        "stop": "stop",
    })));

    let _sid = h.new_session().await;
    h.dispatch(Action::SendPrompt("Edit hello.txt".into()));

    // Wait for ToolApproval overlay in Pager.
    h.pump_until(TIMEOUT, |h| h.pending_permission().is_some())
        .await;
    let perm = h.pending_permission().unwrap();
    assert!(
        perm.title.contains("search_replace"),
        "expected search_replace approval title, got: {}",
        perm.title
    );
    // File must remain untouched while waiting for approval.
    assert_eq!(std::fs::read_to_string(&target_file).unwrap(), "line1\nline2\n");

    // Approve via real Action::PermissionSelect -> oneshot bridge -> resolve_interaction_for.
    let allow_once = perm
        .allow_once_option_id
        .expect("AllowOnce option must exist");
    h.dispatch(Action::PermissionSelect(allow_once));

    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 1 && !h.has_pending_tasks()
    })
    .await;

    assert!(h.pending_permission().is_none());
    assert_eq!(
        std::fs::read_to_string(&target_file).unwrap(),
        "line1\nline2_approved\n"
    );
    assert_eq!(h.user_prompts().len(), 1);
    assert_eq!(h.turn_completed_blocks().len(), 1);
    assert!(
        h.assistant_texts()
            .last()
            .is_some_and(|t| t.contains("Updated hello.txt after approval."))
    );

    h.shutdown().await;
}

/// 8. Concurrent tool batch `[T1=read_file (auto-approved), T2=search_replace (pending approval)]`:
/// `T1` completing while `T2` is still pending must NOT prematurely steer a queued prompt;
/// once `T2` is approved and settles, the queued prompt steers cleanly into the next model step.
#[tokio::test]
async fn concurrent_tool_batch_gates_steer_until_sibling_tool_settles() {
    let proto = ScriptedProtocol::new(Vec::new());
    let mut h = ContractHarness::new(
        test_runtime_config(PermissionMode::Ask),
        Arc::clone(&proto) as Arc<dyn Protocol>,
    );
    let file_a = h.workspace_path().join("a.txt");
    let file_b = h.workspace_path().join("b.txt");
    std::fs::write(&file_a, "alpha content\n").unwrap();
    std::fs::write(&file_b, "beta old\n").unwrap();

    let read_args = serde_json::to_string(&json!({
        "target_file": file_a.to_string_lossy(),
    }))
    .unwrap();
    let edit_args = serde_json::to_string(&json!({
        "file_path": file_b.to_string_lossy(),
        "old_string": "beta old",
        "new_string": "beta new",
    }))
    .unwrap();
    proto.push_step(ScriptedStep::Complete(json!({
        "text": "",
        "stop": "tools",
        "toolCalls": [
            {"id": "call_read_fast", "name": "read_file", "arguments": read_args},
            {"id": "call_edit_gated", "name": "search_replace", "arguments": edit_args}
        ],
    })));
    proto.push_step(ScriptedStep::Complete(json!({
        "text": "Received steered guidance after full batch.",
        "stop": "stop",
    })));

    let sid = h.new_session().await;
    h.dispatch(Action::SendPrompt("Run concurrent read and edit".into()));

    // Wait until T1 (`read_file`) finished AND T2 (`search_replace`) is awaiting approval.
    h.pump_until(TIMEOUT, |h| {
        let t1_done = h.recorded_events().iter().any(|e| {
            matches!(
                &e.event,
                RuntimeEvent::ToolCallState {
                    call_id,
                    status: grow_runtime::ToolCallLifecycle::Completed,
                    ..
                } if call_id == "call_read_fast"
            )
        });
        t1_done && h.pending_permission().is_some()
    })
    .await;

    // Enqueue a plain prompt while T2 is still awaiting approval.
    h.dispatch(Action::SendPrompt("wait for full tool batch".into()));
    h.pump_until(TIMEOUT, |h| {
        h.recorded_events()
            .iter()
            .any(|e| matches!(&e.event, RuntimeEvent::QueueUpdated(items) if items.len() == 1))
    })
    .await;

    // Negative assertion: prompt MUST remain queued while T2 is pending approval!
    h.pump_for(Duration::from_millis(80)).await;
    let mid_snap = h.runtime().snapshot_for(Some(&sid)).await.unwrap();
    assert_eq!(
        mid_snap.draft_queue.len(),
        1,
        "queued prompt must NOT prematurely steer while sibling tool T2 is awaiting approval"
    );
    assert_eq!(
        proto.recorded_requests().len(),
        1,
        "model must not advance to step 2 while T2 is pending"
    );

    // Approve T2 -> T2 completes -> batch settles -> queued prompt steers into step 2!
    let allow_once = h
        .pending_permission()
        .unwrap()
        .allow_once_option_id
        .unwrap();
    h.dispatch(Action::PermissionSelect(allow_once));

    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 1 && !h.has_pending_tasks()
    })
    .await;

    let reqs = proto.recorded_requests();
    assert_eq!(reqs.len(), 2, "expected 2 model steps within the single turn");
    assert!(
        reqs[1].to_string().contains("wait for full tool batch"),
        "step 2 request must carry the steered draft once full batch settled: {:?}",
        reqs[1]
    );
    assert!(
        h.runtime()
            .snapshot_for(Some(&sid))
            .await
            .unwrap()
            .draft_queue
            .is_empty()
    );
    assert_eq!(std::fs::read_to_string(&file_b).unwrap(), "beta new\n");

    h.shutdown().await;
}

/// 9. Turn-end TOCTOU race: Pager routes a prompt via immediate-server-send while still
/// observing `TurnRunning`, but `RuntimeController`'s root conversation settles to `idle`
/// before `submit_prompt_with_skills_for` runs -> direct submission emits
/// `UserPromptAccepted` + `QueueUpdated([])`, retiring the optimistic echo cleanly so
/// subsequent idle prompts never get trapped in a self-sustaining queue loop.
#[tokio::test]
async fn turn_end_toctou_direct_submit_retires_optimistic_echo_cleanly() {
    let t1_started = Arc::new(Notify::new());
    let t1_release = Arc::new(Notify::new());

    let proto = ScriptedProtocol::new(vec![
        ScriptedStep::HoldBeforeStream {
            started: Arc::clone(&t1_started),
            release: Arc::clone(&t1_release),
            response: json!({"text": "Turn 1 ended.", "stop": "stop"}),
        },
        ScriptedStep::Complete(json!({
            "text": "Turn 2 direct TOCTOU reply.",
            "stop": "stop"
        })),
        ScriptedStep::Complete(json!({
            "text": "Turn 3 normal idle reply.",
            "stop": "stop"
        })),
    ]);

    let mut h = ContractHarness::new(test_runtime_config(PermissionMode::AlwaysApprove), proto);
    let sid = h.new_session().await;

    // Start Turn 1 and wait until Pager is TurnRunning and mock model holds the turn.
    h.dispatch(Action::SendPrompt("Turn 1 prompt".into()));
    let t1_fut = t1_started.notified();
    tokio::pin!(t1_fut);
    let mut started1 = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !started1 || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline, "Turn 1 did not start");
        tokio::select! {
            _ = &mut t1_fut, if !started1 => started1 = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    // Release Turn 1 and wait for RuntimeController's root conversation to settle to idle
    // WITHOUT pumping runtime_rx into Pager — reproducing the exact turn-end TOCTOU window
    // where Pager still sees `TurnRunning` while the runtime is already `idle`!
    t1_release.notify_waiters();
    h.runtime()
        .wait_until_idle_for(Some(&sid), Some(TIMEOUT))
        .await
        .unwrap();
    assert!(
        h.is_turn_running(),
        "Pager must still observe TurnRunning before processing TurnCompleted"
    );

    // User presses Enter in this TOCTOU window -> Pager takes immediate_server_send
    // (pushing an optimistic echo into QueuePane) while backend takes direct submit_parts!
    h.dispatch(Action::SendPrompt("TOCTOU race prompt".into()));
    assert_eq!(
        h.queue_pane_len(),
        1,
        "immediate_server_send must push an optimistic echo before reconciliation"
    );

    // Now pump the full loop -> Turn 1 completes, Turn 2 runs directly, optimistic echo retires.
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 2 && !h.has_pending_tasks()
    })
    .await;

    assert_eq!(
        h.user_prompts().iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
        vec!["Turn 1 prompt", "TOCTOU race prompt"],
        "TOCTOU direct submit must render exactly one UserPrompt bubble"
    );
    assert_eq!(
        h.queue_pane_len(),
        0,
        "optimistic echo must be retired completely after direct submit reconciliation"
    );
    assert!(
        h.runtime()
            .snapshot_for(Some(&sid))
            .await
            .unwrap()
            .draft_queue
            .is_empty()
    );

    // Subsequent idle prompt must start normally (proving no self-sustaining queue loop).
    h.dispatch(Action::SendPrompt("Post-TOCTOU idle prompt".into()));
    assert!(h.is_turn_submitting());
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 3 && !h.has_pending_tasks()
    })
    .await;
    assert_eq!(h.user_prompts().len(), 3);
    assert_eq!(h.queue_pane_len(), 0);

    h.shutdown().await;
}

/// 10. `combine_queued_prompts = true`: consecutive unheld plain drafts merge into a single
/// model submission on idle drain while rendering one `UserPrompt` bubble per merged item.
#[tokio::test]
async fn combine_queued_prompts_merges_unheld_drafts_and_renders_each_bubble() {
    let t1_started = Arc::new(Notify::new());
    let t1_release = Arc::new(Notify::new());

    let proto = ScriptedProtocol::new(vec![
        ScriptedStep::HoldBeforeStream {
            started: Arc::clone(&t1_started),
            release: Arc::clone(&t1_release),
            response: json!({"text": "Turn 1 done.", "stop": "stop"}),
        },
        ScriptedStep::Complete(json!({
            "text": "Combined turn answered both.",
            "stop": "stop"
        })),
    ]);

    let mut cfg = test_runtime_config(PermissionMode::AlwaysApprove);
    cfg.combine_queued_prompts = true;
    let mut h = ContractHarness::new(cfg, Arc::clone(&proto) as Arc<dyn Protocol>);
    let sid = h.new_session().await;

    h.dispatch(Action::SendPrompt("Initial busy turn".into()));
    let t1_fut = t1_started.notified();
    tokio::pin!(t1_fut);
    let mut started1 = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !started1 || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline, "Turn 1 did not start");
        tokio::select! {
            _ = &mut t1_fut, if !started1 => started1 = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    // Queue two plain drafts while Turn 1 is active.
    h.dispatch(Action::SendPrompt("Part A of combined".into()));
    h.dispatch(Action::SendPrompt("Part B of combined".into()));
    h.pump_until(TIMEOUT, |h| {
        h.recorded_events()
            .iter()
            .any(|e| matches!(&e.event, RuntimeEvent::QueueUpdated(items) if items.len() == 2))
    })
    .await;
    assert_eq!(h.queue_pane_len(), 2);

    // Release Turn 1 -> both plain drafts merge into ONE Turn 2 model request,
    // while each item renders its own UserPrompt bubble in Pager!
    t1_release.notify_waiters();
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 2 && !h.has_pending_tasks()
    })
    .await;

    let reqs = proto.recorded_requests();
    assert_eq!(
        reqs.len(),
        2,
        "two consecutive plain queued drafts must merge into a single second model request: {reqs:?}"
    );
    let combined_req = reqs[1].to_string();
    assert!(
        combined_req.contains("Part A of combined") && combined_req.contains("Part B of combined"),
        "combined model request must include both queued prompts: {combined_req}"
    );
    assert_eq!(
        h.user_prompts().iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
        vec!["Initial busy turn", "Part A of combined", "Part B of combined"],
        "each merged queued item must render its own UserPrompt bubble"
    );
    assert_eq!(h.queue_pane_len(), 0);
    assert!(
        h.runtime()
            .snapshot_for(Some(&sid))
            .await
            .unwrap()
            .draft_queue
            .is_empty()
    );

    h.shutdown().await;
}

/// 11. Immediate cancel during `TurnSubmitting` (before `InputIntentCheckpointed` completes)
/// settles cleanly to `Idle` and NEVER submits a zombie turn to the mock protocol, regardless
/// of whether `withdraw_prompt_for` or `checkpoint_input_intent` finishes first.
#[tokio::test]
async fn immediate_cancel_during_turn_submitting_before_checkpoint_never_submits_zombie_turn() {
    let proto = ScriptedProtocol::new(vec![ScriptedStep::Complete(json!({
        "text": "Post-cancel recovery succeeded.",
        "stop": "stop"
    }))]);

    let mut h = ContractHarness::new(
        test_runtime_config(PermissionMode::AlwaysApprove),
        Arc::clone(&proto) as Arc<dyn Protocol>,
    );
    let sid = h.new_session().await;

    // Exercise the pre-checkpoint cancel race back-to-back to ensure deterministic
    // settlement without ever dispatching a zombie prompt to Solaris.
    for round in 0..3 {
        h.set_composer_text("");
        h.dispatch(Action::SendPrompt(format!(
            "Cancel before checkpoint round {round}"
        )));
        assert!(
            h.is_turn_submitting(),
            "round {round}: SendPrompt must enter TurnSubmitting before checkpoint completes"
        );
        assert!(
            h.has_pending_tasks(),
            "round {round}: checkpoint task must still be pending before CancelTurn"
        );

        // Cancel immediately without pumping any task completions.
        h.dispatch(Action::CancelTurn);

        h.pump_until(TIMEOUT, |h| h.is_idle() && !h.has_pending_tasks())
            .await;
        // Negative assertion: wait briefly to ensure no delayed ReadyInputIntent fires.
        h.pump_for(Duration::from_millis(80)).await;

        assert!(
            h.is_idle(),
            "round {round}: agent must remain Idle after pre-checkpoint cancel"
        );
        assert!(
            proto.recorded_requests().is_empty(),
            "round {round}: cancelled pre-checkpoint prompt must NEVER reach mock protocol: {:?}",
            proto.recorded_requests()
        );
        assert!(
            h.turn_completed_blocks().is_empty(),
            "round {round}: cancelled pre-checkpoint prompt must not emit TurnCompleted"
        );
        assert_eq!(h.queue_pane_len(), 0);
        assert!(
            h.runtime()
                .snapshot_for(Some(&sid))
                .await
                .unwrap()
                .draft_queue
                .is_empty()
        );
    }

    // Confirm the session remains completely healthy for a subsequent real turn.
    h.set_composer_text("");
    h.dispatch(Action::SendPrompt("Fresh prompt after pre-checkpoint cancel".into()));
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 1 && !h.has_pending_tasks()
    })
    .await;

    let reqs = proto.recorded_requests();
    assert_eq!(
        reqs.len(),
        1,
        "only the post-cancel follow-up prompt may be submitted to Solaris: {reqs:?}"
    );
    assert!(
        reqs[0]
            .to_string()
            .contains("Fresh prompt after pre-checkpoint cancel"),
        "submitted request must be the follow-up prompt, not a cancelled zombie turn: {:?}",
        reqs[0]
    );
    assert!(
        h.assistant_texts()
            .last()
            .is_some_and(|t| t.contains("Post-cancel recovery succeeded."))
    );

    h.shutdown().await;
}

/// 12. High-frequency delta burst (>2,500 streaming frames — well past the retired 1,024
/// broadcast cap) while the consumer is paused until turn completion must NOT drop
/// `TurnCompleted`, lag the receiver, lose content, or reorder `TurnCompleted` before
/// trailing deltas in the full `AppView <-> RuntimeController` loop.
#[tokio::test]
async fn high_frequency_delta_burst_preserves_turn_completed_and_delta_ordering() {
    let burst_started = Arc::new(Notify::new());
    let burst_release = Arc::new(Notify::new());

    let mut expected_text = String::from("BURST_BEGIN:");
    let mut frames = Vec::with_capacity(2_703);
    for i in 0..200 {
        frames.push(json!({
            "type": "delta",
            "kind": "reasoning",
            "text": format!("r{i:03}|"),
        }));
    }
    frames.push(json!({
        "type": "delta",
        "kind": "text",
        "text": "BURST_BEGIN:",
    }));
    for i in 0..2_500 {
        let chunk = format!("d{i:04}|");
        expected_text.push_str(&chunk);
        frames.push(json!({
            "type": "delta",
            "kind": "text",
            "text": chunk,
        }));
    }
    expected_text.push_str(":BURST_END");
    frames.push(json!({
        "type": "delta",
        "kind": "text",
        "text": ":BURST_END",
    }));
    frames.push(json!({
        "type": "result",
        "text": expected_text,
        "stop": "stop",
        "usage": {"input": 40, "output": 2_500},
    }));

    let proto = ScriptedProtocol::new(vec![
        ScriptedStep::HoldBeforeStream {
            started: Arc::clone(&burst_started),
            release: Arc::clone(&burst_release),
            response: Value::Array(frames),
        },
        ScriptedStep::Complete(json!({
            "text": "Post-burst follow-up.",
            "stop": "stop",
        })),
    ]);

    let mut h = ContractHarness::new(test_runtime_config(PermissionMode::AlwaysApprove), proto);
    let sid = h.new_session().await;

    h.dispatch(Action::SendPrompt("Trigger high-frequency delta burst".into()));
    let started_fut = burst_started.notified();
    tokio::pin!(started_fut);
    let mut started = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !started || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline, "burst turn did not start");
        tokio::select! {
            _ = &mut started_fut, if !started => started = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    // Release the 2,700+ frame burst and let Solaris run all the way to idle WITHOUT
    // polling `runtime_rx` in Pager, forcing backpressure + coalescing through the
    // ordered per-subscriber `RuntimeEventReceiver`.
    burst_release.notify_waiters();
    h.runtime()
        .wait_until_idle_for(Some(&sid), Some(TIMEOUT))
        .await
        .unwrap();

    // Now pump the full `AppView <-> RuntimeController` loop to completion.
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 1 && !h.has_pending_tasks()
    })
    .await;

    let completed_indices: Vec<usize> = h
        .recorded_events()
        .iter()
        .enumerate()
        .filter_map(|(idx, env)| matches!(env.event, RuntimeEvent::TurnCompleted { .. }).then_some(idx))
        .collect();
    assert_eq!(
        completed_indices.len(),
        1,
        "TurnCompleted must arrive exactly once and never be dropped under delta bursts"
    );
    let completed_idx = completed_indices[0];

    let text_delta_indices: Vec<usize> = h
        .recorded_events()
        .iter()
        .enumerate()
        .filter_map(|(idx, env)| matches!(env.event, RuntimeEvent::TextDelta { .. }).then_some(idx))
        .collect();
    assert!(
        !text_delta_indices.is_empty(),
        "expected streaming TextDelta events to be delivered"
    );
    for (idx, env) in h.recorded_events().iter().enumerate() {
        if matches!(
            env.event,
            RuntimeEvent::TextDelta { .. } | RuntimeEvent::ReasoningDelta { .. }
        ) {
            assert!(
                idx < completed_idx,
                "streaming delta at event index {idx} must strictly precede TurnCompleted at {completed_idx}"
            );
        }
    }

    let rendered = h.assistant_texts();
    assert_eq!(
        rendered.last().map(String::as_str),
        Some(expected_text.as_str()),
        "all 2,500+ burst chunks from BURST_BEGIN: through :BURST_END must render intact"
    );

    // Follow-up turn confirms receiver and AppView stay clean after burst drain.
    h.dispatch(Action::SendPrompt("After burst".into()));
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 2 && !h.has_pending_tasks()
    })
    .await;
    assert_eq!(
        h.assistant_texts().last().map(String::as_str),
        Some("Post-burst follow-up.")
    );

    h.shutdown().await;
}

/// 13. Mid-turn model switch in a multi-step tool turn persistently displays `<old> → <new>`
/// in the footer and `model → <new> (next step)` in `live_status`, then commits via Solaris
/// `steer` at `BoundaryCommit` so Step 2 of the SAME turn executes on the new model and TUI
/// settles with a confirmation toast (zero phantom turns).
#[tokio::test]
async fn mid_turn_model_switch_displays_transition_and_applies_on_next_step() {
    let step1_started = Arc::new(Notify::new());
    let step1_release = Arc::new(Notify::new());

    let list_args = serde_json::to_string(&json!({"target_directory": "."})).unwrap();
    let proto = ScriptedProtocol::new(vec![
        ScriptedStep::HoldBeforeStream {
            started: Arc::clone(&step1_started),
            release: Arc::clone(&step1_release),
            response: json!({
                "text": "",
                "toolCalls": [{
                    "id": "call_switch_ls",
                    "name": "list_dir",
                    "arguments": list_args
                }],
                "stop": "tools",
            }),
        },
        ScriptedStep::Complete(json!({
            "text": "Finished step 2 on GPT-5 Pro.",
            "stop": "stop",
        })),
    ]);

    let mut cfg = test_runtime_config(PermissionMode::AlwaysApprove);
    cfg.models.insert(
        "openai/gpt-5-pro".to_owned(),
        ResolvedModelEntry {
            key: "openai/gpt-5-pro".to_owned(),
            provider_id: "openai".to_owned(),
            wire_model: "gpt-5-pro".to_owned(),
            display_name: "GPT-5 Pro".to_owned(),
            protocol: ProviderProtocol::OpenaiResponses,
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key: Some("sk-test-openai".to_owned()),
            env_key: None,
            extra_headers: IndexMap::new(),
            context_window: 256_000,
            max_output_tokens: 16_384,
            supports_images: true,
            reasoning_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
        },
    );

    let mut h = ContractHarness::new(cfg, Arc::clone(&proto) as Arc<dyn Protocol>);
    let _sid = h.new_session().await;

    h.dispatch(Action::SendPrompt("Inspect repo then summarize".into()));
    let started_fut = step1_started.notified();
    tokio::pin!(started_fut);
    let mut started = false;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !started || !h.is_turn_running() {
        assert!(tokio::time::Instant::now() < deadline, "step 1 did not start");
        tokio::select! {
            _ = &mut started_fut, if !started => started = true,
            _ = h.pump_once(Duration::from_millis(25)) => {}
        }
    }

    // Switch model mid-turn while step 1 is in flight.
    h.dispatch(Action::SwitchModel {
        model_id: grow_runtime::types::ModelId::new("openai/gpt-5-pro"),
        effort: Some(ReasoningEffort::High),
    });

    // Persistent TUI indicators must be visible immediately while step 1 is still active.
    assert_eq!(
        h.prompt_model_label(false).as_deref(),
        Some("GPT-5 → GPT-5 Pro (high)")
    );
    assert_eq!(
        h.live_status(120).as_deref(),
        Some("model → GPT-5 Pro (high) (next step)")
    );
    assert!(
        h.active_toast()
            .is_some_and(|t| t.contains("switching at next step"))
    );

    // Wait for SwitchModel effect task to finish sending Solaris steer before releasing step 1.
    h.pump_until(TIMEOUT, |h| !h.has_pending_tasks()).await;
    // Still visibly transitioning until BoundaryCommit commits it!
    assert_eq!(
        h.prompt_model_label(false).as_deref(),
        Some("GPT-5 → GPT-5 Pro (high)")
    );

    // Release step 1 -> tool executes -> BoundaryCommit applies GPT-5 Pro -> step 2 runs on it.
    step1_release.notify_waiters();
    h.pump_until(TIMEOUT, |h| {
        h.is_idle() && h.turn_completed_blocks().len() == 1 && !h.has_pending_tasks()
    })
    .await;

    // Verify Step 1 ran on `gpt-5` and Step 2 of the SAME turn ran on `gpt-5-pro`.
    let reqs = proto.recorded_requests();
    let models: Vec<&str> = reqs
        .iter()
        .filter_map(|r| {
            r.pointer("/model/id")
                .or_else(|| r.pointer("/payload/model"))
                .and_then(Value::as_str)
        })
        .collect();
    assert_eq!(
        models,
        vec!["gpt-5", "gpt-5-pro"],
        "step 2 inside the same turn must execute on gpt-5-pro: {reqs:?}"
    );

    // Footer and live_status must have settled cleanly with confirmation toast and no phantom turn.
    assert_eq!(
        h.prompt_model_label(false).as_deref(),
        Some("GPT-5 Pro (high)")
    );
    assert_eq!(h.live_status(120), None);
    assert!(
        h.active_toast()
            .is_some_and(|t| t.contains("Model switched") && t.contains("GPT-5 Pro (high)")),
        "expected switched confirmation toast, got {:?}",
        h.active_toast()
    );
    assert_eq!(h.turn_completed_blocks().len(), 1);
    assert!(
        h.assistant_texts()
            .last()
            .is_some_and(|t| t.contains("Finished step 2 on GPT-5 Pro."))
    );

    h.shutdown().await;
}
