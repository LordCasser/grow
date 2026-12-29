use super::*;

fn checkpoint_image_send(app: &mut AppView) -> Effect {
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    agent.prompt.set_text("describe ");
    agent.prompt.set_cursor(agent.prompt.text().len());
    agent
        .prompt
        .insert_image(crate::prompt_images::from_clipboard_data(
            &crate::clipboard::ImageData {
                data: vec![1, 2, 3, 4],
                mime_type: "image/png".into(),
            },
        ))
        .unwrap();
    let text = agent.prompt.text().to_owned();
    let mut effects = dispatch(Action::SendPrompt(text), app);
    assert_eq!(effects.len(), 1);
    let send = effects.remove(0);
    assert!(matches!(send, Effect::SendPromptBlocks { .. }));
    send
}

fn checkpoint_result(app: &AppView, send: Effect, result: Result<(), String>) -> Action {
    let (agent_id, session_id, prompt_id, _) = send.prompt_rpc_identity().unwrap();
    Action::TaskComplete(TaskResult::InputIntentCheckpointed {
        agent_id,
        session_id: session_id.clone(),
        binding_epoch: app.agents[&agent_id].session_binding_epoch,
        prompt_id: prompt_id.to_owned(),
        send: Box::new(send),
        result,
    })
}

#[tokio::test]
async fn image_checkpoint_failure_releases_submission_and_allows_exact_retry() {
    if crate::test_util::run_with_isolated_grow_home(concat!(
        module_path!(),
        "::image_checkpoint_failure_releases_submission_and_allows_exact_retry"
    )) {
        return;
    }
    let mut app = test_app_with_agent();
    let send = checkpoint_image_send(&mut app);
    let id = AgentId(0);
    let prompt_id = send.prompt_rpc_identity().unwrap().2.to_owned();
    let original = app.agents[&id].session.in_flight_prompt.clone().unwrap();
    let agent = app.agents.get_mut(&id).unwrap();
    assert!(agent.session.state.is_turn_submitting());

    // Exercise the production checkpoint rejection for an image snapshot.
    let checkpoint = app.checkpoint_input_intent(id, prompt_id.clone(), None, None);
    let result = match checkpoint {
        Ok(done) => done.await.unwrap().map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    assert!(result.is_err());
    let action = checkpoint_result(&app, send, result);
    assert!(dispatch(action, &mut app).is_empty());
    let agent = &app.agents[&id];
    assert!(agent.session.state.is_idle());
    assert!(agent.session.current_prompt_id.is_none());
    assert!(agent.session.turn_started_at.is_none());
    assert_eq!(agent.prompt.text(), original.text);
    assert_eq!(agent.prompt.images.len(), 1);
    assert_eq!(
        agent.prompt.images[0].encoded_bytes,
        original.images[0].encoded_bytes
    );

    let mut effects = dispatch(Action::SendPrompt(original.text), &mut app);
    assert_eq!(effects.len(), 1);
    let retry = effects.remove(0);
    assert!(
        matches!(&retry, Effect::SendPromptBlocks { prompt_id: retry_id, images, .. }
        if retry_id == &prompt_id && images[0].encoded_bytes == original.images[0].encoded_bytes)
    );
    app.checkpoint_input_intent(id, prompt_id, None, None)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let action = checkpoint_result(&app, retry, Ok(()));
    assert!(matches!(
        dispatch(action, &mut app).as_slice(),
        [Effect::ReadyInputIntent { .. }]
    ));
    assert!(app.agents[&id].session.state.is_turn_submitting());
}

#[test]
fn image_checkpoint_failure_preserves_new_edits_without_auto_retry() {
    let mut app = test_app_with_agent();
    let send = checkpoint_image_send(&mut app);
    let prompt_id = send.prompt_rpc_identity().unwrap().2.to_owned();
    app.agents
        .get_mut(&AgentId(0))
        .unwrap()
        .prompt
        .set_text("new draft");
    let action = checkpoint_result(&app, send, Err("checkpoint failed".into()));
    assert!(dispatch(action, &mut app).is_empty());
    let agent = &app.agents[&AgentId(0)];
    assert!(agent.session.state.is_idle());
    assert_eq!(agent.prompt.text(), "new draft");
    let queued = agent.session.pending_prompts.front().unwrap();
    assert_eq!(queued.prompt_id.as_deref(), Some(prompt_id.as_str()));
    assert_eq!(
        queued.images[0].encoded_bytes.as_deref(),
        Some(&[1, 2, 3, 4][..])
    );
    assert!(queued.requires_review);
    assert!(dispatch(Action::DrainQueue, &mut app).is_empty());
}

#[test]
fn image_checkpoint_failure_does_not_release_another_or_running_foreground() {
    for (same_prompt, state) in [
        (false, AgentState::TurnSubmitting),
        (false, AgentState::TurnRunning),
        (true, AgentState::TurnRunning),
    ] {
        let mut app = test_app_with_agent();
        let send = checkpoint_image_send(&mut app);
        let agent = app.agents.get_mut(&AgentId(0)).unwrap();
        if !same_prompt {
            agent.session.current_prompt_id = Some("other-prompt".into());
        }
        agent.session.state = state.clone();
        let foreground = agent.session.current_prompt_id.clone();
        let started = agent.session.turn_started_at;
        let action = checkpoint_result(&app, send, Err("checkpoint failed".into()));
        assert!(dispatch(action, &mut app).is_empty());
        let agent = &app.agents[&AgentId(0)];
        assert_eq!(
            std::mem::discriminant(&agent.session.state),
            std::mem::discriminant(&state),
        );
        assert_eq!(agent.session.current_prompt_id, foreground);
        assert_eq!(agent.session.turn_started_at, started);
    }
}

fn failed_image_submission(app: &mut AppView) -> Vec<Effect> {
    let id = AgentId(0);
    let agent = app.agents.get_mut(&id).unwrap();
    let image = crate::prompt_images::from_clipboard_data(&crate::clipboard::ImageData {
        data: vec![1, 2, 3, 4],
        mime_type: "image/png".into(),
    });
    let mut composer = crate::views::prompt_widget::PromptWidget::new();
    composer.set_text("describe ");
    composer.set_cursor(composer.text().len());
    composer.insert_image(image).unwrap();
    let (text, images, chip_elements) = composer.stash().into_submission();
    agent.session.state = AgentState::TurnSubmitting;
    agent.session.current_prompt_id = Some("failed-image".into());
    agent.session.in_flight_prompt = Some(crate::app::session::InFlightPrompt {
        prompt_id: Some("failed-image".into()),
        admission_resolved: None,
        frozen_skill_selection: None,
        expected_turn_id: None,
        text,
        images,
        scrollback_entry: crate::scrollback::EntryId::new(1),
        combined_scrollback_entries: vec![],
        chip_elements,
    });
    dispatch(
        Action::TaskComplete(TaskResult::PromptResponse {
            agent_id: id,
            result: Err("input artifact write failed".into()),
            http_status: None,
            prompt_id: Some("failed-image".into()),
        }),
        app,
    )
}

#[test]
fn failed_image_admission_restores_structured_draft_for_explicit_retry() {
    let mut app = test_app_with_agent();
    assert!(failed_image_submission(&mut app).is_empty());
    let agent = &app.agents[&AgentId(0)];
    assert!(agent.prompt.text().starts_with("describe [Image #1]"));
    assert_eq!(agent.prompt.images.len(), 1);
    assert_eq!(
        agent.prompt.images[0].encoded_bytes.as_deref(),
        Some(&[1, 2, 3, 4][..])
    );
    let text = agent.prompt.text().to_owned();
    let effects = dispatch(Action::SendPrompt(text), &mut app);
    assert!(matches!(
        effects.as_slice(),
        [Effect::SendPromptBlocks { images, prompt_id, .. }]
            if images.len() == 1 && prompt_id == "failed-image"
    ));
}

#[test]
fn failed_image_admission_preserves_newer_draft_and_holds_retry() {
    let mut app = test_app_with_agent();
    app.agents
        .get_mut(&AgentId(0))
        .unwrap()
        .prompt
        .set_text("new draft");
    assert!(failed_image_submission(&mut app).is_empty());
    let agent = &app.agents[&AgentId(0)];
    assert_eq!(agent.prompt.text(), "new draft");
    let queued = agent.session.pending_prompts.front().unwrap();
    assert!(queued.text.starts_with("describe [Image #1]"));
    assert_eq!(queued.images.len(), 1);
    assert!(queued.requires_review);
    assert!(
        dispatch(Action::DrainQueue, &mut app).is_empty(),
        "failed input must not loop automatically"
    );
}

#[test]
fn failed_image_retry_does_not_attach_images_to_new_placeholder_text() {
    let mut app = test_app_with_agent();
    let effects = dispatch(
        Action::SendPrompt("[Image #1: /tmp/previous.png]".into()),
        &mut app,
    );
    assert!(
        matches!(effects.as_slice(), [Effect::SendPrompt { text, .. }] if text == "[Image #1: /tmp/previous.png]")
    );
}

#[test]
fn failed_image_interjection_keeps_attachments_and_requires_review() {
    let mut app = test_app_with_agent();
    let image = crate::prompt_images::from_clipboard_data(&crate::clipboard::ImageData {
        data: vec![1, 2, 3],
        mime_type: "image/png".into(),
    });
    let effects = dispatch(
        Action::TaskComplete(TaskResult::InterjectFailed {
            agent_id: AgentId(0),
            error: "admission failed".into(),
            expected_turn_id: "turn-1".into(),
            interjection_id: "interjection-1".into(),
            text: "image".into(),
            blocks: None,
            images: vec![image],
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    let draft = app.agents[&AgentId(0)]
        .session
        .pending_prompts
        .front()
        .unwrap();
    assert_eq!(draft.images.len(), 1);
    assert!(draft.requires_review);
    // Queue editing restores precisely this snapshot. A missing image chip
    // would make the next stash/drain silently discard its attachment.
    let mut composer = crate::views::prompt_widget::PromptWidget::new();
    composer.restore(crate::views::prompt_widget::StashedPrompt::from_submission(
        draft.text.clone(),
        draft.images.clone(),
        draft.chip_elements.clone(),
    ));
    composer.textarea.insert_str(" retry");
    let (_, images, chips) = composer.stash().into_submission();
    assert_eq!(images.len(), 1);
    assert_eq!(chips.len(), 1);
    assert_eq!(images[0].encoded_bytes.as_deref(), Some(&[1, 2, 3][..]));
    assert!(dispatch(Action::DrainQueue, &mut app).is_empty());
    let (text, images, expected_turn_id, prompt_id) = {
        let agent = app.agents.get_mut(&AgentId(0)).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("newer-turn".into());
        let row = agent.session.pending_prompts.front().unwrap();
        (
            row.text.clone(),
            row.images.clone(),
            row.expected_turn_id.clone(),
            row.prompt_id.clone(),
        )
    };
    let effects = dispatch(
        Action::SteerPrompt {
            text,
            images,
            expected_turn_id,
            prompt_id,
        },
        &mut app,
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::SendInterject {
            expected_turn_id,
            interjection_id,
            ..
        }] if expected_turn_id == "turn-1" && interjection_id == "interjection-1"
    ));
}

#[test]
fn steer_targets_the_existing_turn_and_emits_no_new_prompt() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("turn-1".into());
    }

    let effects = dispatch(
        Action::SteerPrompt {
            text: "additional evidence".into(),
            images: vec![],
            expected_turn_id: None,
            prompt_id: None,
        },
        &mut app,
    );

    assert!(matches!(
        effects.as_slice(),
        [Effect::SendInterject { expected_turn_id, text, .. }]
            if expected_turn_id == "turn-1" && text == "additional evidence"
    ));
    assert!(
        app.agents[&id].scrollback.is_empty(),
        "steering is rendered after durable consumption"
    );
    assert_ne!(
        app.agents[&id]
            .toast
            .as_ref()
            .map(|(text, _)| text.as_str()),
        Some("Interjection sent"),
        "dispatch alone must not claim delivery"
    );
    assert_eq!(
        app.agents[&id].session.current_prompt_id.as_deref(),
        Some("turn-1")
    );
}

#[test]
fn steer_without_foreground_is_rejected_locally() {
    let mut app = test_app_with_agent();
    let effects = dispatch(
        Action::SteerPrompt {
            text: "late".into(),
            images: vec![],
            expected_turn_id: None,
            prompt_id: None,
        },
        &mut app,
    );
    assert!(effects.is_empty());
    assert_eq!(
        app.agents[&AgentId(0)]
            .toast
            .as_ref()
            .map(|(text, _)| text.as_str()),
        Some("No active turn to steer")
    );
}

#[test]
fn cancel_during_checkpoint_aborts_ready_send_and_restores_draft_both_orderings() {
    // Order A1: InputIntentCheckpointed(Ok) arrives while still in TurnCancelling ->
    // aborts ReadyInputIntent, removes uncommitted bubble, restores draft, returns to Idle.
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let mut send_effects = dispatch(Action::SendPrompt("cancel me fast".into()), &mut app);
    assert_eq!(send_effects.len(), 1);
    let send = send_effects.remove(0);
    assert!(app.agents[&id].session.state.is_turn_submitting());
    assert_eq!(app.agents[&id].scrollback.len(), 1);

    let cancel_effects = dispatch(Action::CancelTurn, &mut app);
    assert!(matches!(
        cancel_effects.as_slice(),
        [Effect::CancelTurn {
            rewind_prompt: Some(_),
            ..
        }]
    ));
    assert!(app.agents[&id].session.state.is_cancelling());

    let after_checkpoint = dispatch(checkpoint_result(&app, send, Ok(())), &mut app);
    assert!(
        after_checkpoint.is_empty(),
        "cancelled submission must NOT emit Effect::ReadyInputIntent: {after_checkpoint:?}"
    );
    assert!(app.agents[&id].session.state.is_idle());
    assert_eq!(app.agents[&id].scrollback.len(), 0);
    assert_eq!(app.agents[&id].prompt.text(), "cancel me fast");

    // Order A2: PromptWithdrawalComplete(Err, Absent) settles TurnCancelling -> Idle FIRST,
    // then late InputIntentCheckpointed(Ok) arrives -> must NOT emit zombie ReadyInputIntent!
    let mut app = test_app_with_agent();
    let mut send_effects = dispatch(Action::SendPrompt("zombie guard".into()), &mut app);
    let send = send_effects.remove(0);
    let cancel_effects = dispatch(Action::CancelTurn, &mut app);
    let Effect::CancelTurn {
        session_id,
        rewind_prompt: Some(pid),
        ..
    } = &cancel_effects[0]
    else {
        panic!("expected withdrawal CancelTurn");
    };
    dispatch(
        Action::TaskComplete(TaskResult::PromptWithdrawalComplete {
            session_id: session_id.clone(),
            prompt_id: pid.clone(),
            result: Err("This prompt is no longer the active turn".into()),
            fallback_status: Some(grow_runtime::PromptStatusSnapshot::Absent),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_idle());

    let late_checkpoint = dispatch(checkpoint_result(&app, send, Ok(())), &mut app);
    assert!(
        late_checkpoint.is_empty(),
        "late checkpoint for already-settled prompt must NOT emit zombie ReadyInputIntent: {late_checkpoint:?}"
    );
}

#[test]
fn immediate_server_queue_send_still_passes_checkpoint_while_another_turn_runs() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents
        .get_mut(&id)
        .unwrap()
        .adopt_running_prompt("running-turn-1".into());

    let mut effects = dispatch(Action::SendPrompt("queued behind turn 1".into()), &mut app);
    assert_eq!(effects.len(), 1);
    let send = effects.remove(0);
    let pid = send.prompt_rpc_identity().unwrap().2.to_owned();
    assert!(app.agents[&id].session.server_queue.is_unconfirmed(&pid));

    let ready = dispatch(checkpoint_result(&app, send, Ok(())), &mut app);
    assert!(
        matches!(ready.as_slice(), [Effect::ReadyInputIntent { .. }]),
        "unconfirmed optimistic queue send must still dispatch ReadyInputIntent: {ready:?}"
    );
}

#[test]
fn live_snapshot_before_checkpoint_preserves_unconfirmed_echo_and_minimal_rewind_clears_it() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = app.agents[&id].session.session_id.clone().unwrap();
    {
        let agent = app.agents.get_mut(&id).unwrap();
        // Non-empty scrollback so live RuntimeEvent::Snapshot takes `same_session && !replay`.
        agent
            .scrollback
            .push_block(RenderBlock::user_prompt("turn 1"));
        agent.adopt_running_prompt("running-turn-1".into());
    }

    // Queue P2 while Turn 1 is running -> P2 is unconfirmed and enters async checkpoint.
    let mut effects = dispatch(Action::SendPrompt("queued before snapshot".into()), &mut app);
    assert_eq!(effects.len(), 1);
    let send = effects.remove(0);
    let p2 = send.prompt_rpc_identity().unwrap().2.to_owned();
    assert!(app.agents[&id].session.server_queue.is_unconfirmed(&p2));

    // A live slow-observer / lag-recovery Snapshot arrives before checkpoint completes,
    // carrying empty draft_queue (P2 has not reached RuntimeController yet).
    let snap = grow_runtime::SessionRuntimeSnapshot {
        session_id: sid.0.to_string(),
        title: "Test".into(),
        manual_title: false,
        cwd: PathBuf::from("/tmp"),
        worktree_path: None,
        behavior: tools::types::BehaviorId::Normal,
        behavior_availability: None,
        permission_mode: grow_runtime::PermissionMode::Ask,
        agent_name: "grow".into(),
        model_state: grow_runtime::types::SessionModelState::new("test/m", Vec::new()),
        context: grow_runtime::types::ContextInfo::default(),
        usage: grow_runtime::types::PromptUsage::default(),
        active_headline: None,
        task_board_rev: None,
        todos: Vec::new(),
        goal: None,
        draft_queue: Vec::new(),
        scheduled_tasks: Vec::new(),
        background_tasks: Vec::new(),
        subagents: Vec::new(),
        available_tools: Vec::new(),
        safe_points: Vec::new(),
        history: grow_runtime::HistoryMeta::default(),
    };
    assert!(crate::app::runtime_handler::handle_runtime_event(
        grow_runtime::RuntimeEventEnvelope::session(
            sid.0.to_string(),
            grow_runtime::RuntimeEvent::Snapshot(Box::new(snap)),
        ),
        &mut app,
    ));

    // P2 must survive the live Snapshot as unconfirmed so InputIntentCheckpointed dispatches it!
    assert!(
        app.agents[&id].session.server_queue.is_unconfirmed(&p2),
        "live same-session Snapshot must preserve still-unconfirmed optimistic echoes"
    );
    let ready = dispatch(checkpoint_result(&app, send, Ok(())), &mut app);
    assert!(
        matches!(ready.as_slice(), [Effect::ReadyInputIntent { .. }]),
        "live Snapshot must not silently drop an in-flight checkpointed queue send: {ready:?}"
    );

    // Explicit Minimal-mode /rewind clears stale server_queue items (including unconfirmed echoes).
    app.screen_mode = crate::app::ScreenMode::Minimal;
    let epoch = app.agents[&id].session_binding_epoch;
    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: sid,
            session_binding_epoch: epoch,
            response: crate::views::rewind::RewindResponse {
                success: true,
                target_prompt_index: 0,
                error: None,
                prompt_text: Some("turn 1".into()),
                history: Default::default(),
            },
        }),
        &mut app,
    );
    assert!(
        app.agents[&id].session.server_queue.is_empty(),
        "Minimal-mode rewind must clear server_queue including unconfirmed echoes"
    );
    assert_eq!(app.agents[&id].session.server_queue.unconfirmed_count(), 0);
}

#[test]
fn queue_control_version_mismatch_maps_to_specific_toast_reason() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = app.agents[&id].session.session_id.clone().unwrap();
    let epoch = app.agents[&id].session_binding_epoch;
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.server_queue.replace_authoritative(vec![
            grow_runtime::queue::DraftQueueItem {
                id: "q-1".into(),
                version: 1,
                text: "queued item".into(),
                attachments: Vec::new(),
                skill_information: None,
                held_by_edit_id: None,
            },
        ]);
        agent.sync_queue_pane();
        agent.toggle_queue_pane(&mut Vec::new());
        let row_id = agent.queue.entry_ids()[0];
        agent.queue.list_state.select_by_id(row_id);
        let mut hold_effects = Vec::new();
        let key_e = crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('e'),
            crossterm::event::KeyModifiers::NONE,
        );
        let registry = crate::actions::ActionRegistry::defaults();
        let _ = agent.handle_queue_key(&key_e, &registry, &mut hold_effects);
        assert_eq!(hold_effects.len(), 1);
    }
    let edit_id = app.agents[&id]
        .server_queue_edit
        .as_ref()
        .expect("pending server queue hold")
        .edit_id
        .clone();
    dispatch(
        Action::TaskComplete(TaskResult::QueueControlResolved {
            agent_id: id,
            session_id: sid,
            binding_epoch: epoch,
            operation: crate::app::actions::QueueControlOperation::Hold,
            id: "q-1".into(),
            expected_version: 1,
            edit_id: Some(edit_id),
            result: Ok(crate::app::actions::QueueControlWire {
                applied: false,
                version: None,
                reason: Some("version_mismatch".into()),
            }),
        }),
        &mut app,
    );
    assert!(
        app.agents[&id]
            .toast
            .as_ref()
            .is_some_and(|(t, _)| t.message.contains("prompt changed; refresh the queue")),
        "version_mismatch must map to specific queue reason toast, got: {:?}",
        app.agents[&id].toast
    );
}
