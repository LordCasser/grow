//! Tests for conversation rewind dispatchers and prompt-entry lookup.

use super::*;

#[test]
fn cancel_does_not_rewind_when_in_flight_block_committed() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    dispatch(Action::SendPrompt("queued prompt".into()), &mut app);
    assert!(app.agents[&id].session.in_flight_prompt.is_some());
    assert_eq!(app.agents[&id].scrollback.len(), 1);

    let entry_id = app.agents[&id]
        .session
        .in_flight_prompt
        .as_ref()
        .unwrap()
        .scrollback_entry;
    let idx = app.agents[&id].scrollback.index_of_id(entry_id).unwrap();
    app.agents
        .get_mut(&id)
        .unwrap()
        .scrollback
        .mark_committed(idx);

    let effects = dispatch(Action::CancelTurn, &mut app);
    assert_eq!(effects.len(), 1);
    assert!(matches!(&effects[0], Effect::CancelTurn { .. }));

    assert!(
        app.agents[&id].prompt.text().is_empty(),
        "committed in-flight block must not be rewound into the input"
    );
    assert_eq!(
        app.agents[&id].scrollback.len(),
        1,
        "committed block must stay in scrollback (it's already printed)"
    );
    assert!(app.agents[&id].session.state.is_cancelling());
}

#[test]
fn rewind_then_resubmit_drains_immediately_and_discards_orphan() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    dispatch(Action::SendPrompt("first".into()), &mut app);
    let first_pid = app.agents[&id].session.current_prompt_id.clone();
    assert!(first_pid.is_some());
    dispatch(Action::CancelTurn, &mut app);
    confirm_prompt_withdrawal(&mut app, id);
    assert!(app.agents[&id].session.state.is_idle());
    assert!(app.agents[&id].session.current_prompt_id.is_none());

    let effects = dispatch(Action::SendPrompt("second".into()), &mut app);
    assert_eq!(effects.len(), 1);
    assert!(matches!(&effects[0], Effect::SendPrompt { text, .. } if text == "second"));
    assert!(app.agents[&id].session.state.is_turn_running());
    let second_pid = app.agents[&id].session.current_prompt_id.clone();
    assert!(second_pid.is_some());
    assert_ne!(first_pid, second_pid);
    let sid = app.agents[&id].session.session_id.clone().unwrap();
    crate::app::runtime_handler::handle_runtime_event(
        grow_runtime::RuntimeEventEnvelope::session(
            sid.0.to_string(),
            grow_runtime::RuntimeEvent::TurnCancelled {
                conversation_id: "main".into(),
                turn_id: "withdrawn-turn".into(),
                prompt_id: None,
            },
        ),
        &mut app,
    );
    assert_eq!(app.agents[&id].session.current_prompt_id, second_pid);

    dispatch(
        Action::TaskComplete(TaskResult::PromptResponse {
            agent_id: id,
            result: Ok(event_model::PromptResponse::new(event_model::StopReason::Cancelled).meta(
                serde_json::json!({ "promptId": first_pid })
                    .as_object()
                    .cloned(),
            )),
            http_status: None,
            prompt_id: None,
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_turn_running());
    assert_eq!(app.agents[&id].session.current_prompt_id, second_pid);
}

fn app_mid_inline_edit(edited: &str) -> AppView {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let agent = app.agents.get_mut(&id).unwrap();
    agent
        .scrollback
        .push_block(RenderBlock::user_prompt("fix the bug"));
    agent
        .scrollback
        .push_block(RenderBlock::agent_message("done"));
    agent.scrollback.prepare_layout(80, 40);
    assert!(agent.enter_inline_edit(0));
    agent
        .inline_edit
        .as_mut()
        .unwrap()
        .textarea
        .set_text(edited);
    agent.prompt.set_text("composer draft");
    app
}

fn rewind_point(prompt_index: usize) -> crate::views::rewind::RewindPointInfo {
    crate::views::rewind::RewindPointInfo {
        prompt_index,
        message_index: prompt_index as u64,
        point_id: format!("point-{prompt_index}"),
        branch_id: "branch".into(),
        head: "head".into(),
        created_at: String::new(),
        prompt_preview: Some("fix the bug".into()),
    }
}

fn points_loaded(app: &AppView, id: AgentId) -> Action {
    Action::TaskComplete(TaskResult::RewindPointsLoaded {
        request_id: app.agents[&id].rewind_read.as_ref().unwrap().0,
        agent_id: id,
        points: vec![rewind_point(0)],
    })
}

fn rewind_success(target: usize, prompt_text: &str) -> crate::views::rewind::RewindResponse {
    crate::views::rewind::RewindResponse {
        success: true,
        target_prompt_index: target,
        error: None,
        prompt_text: Some(prompt_text.into()),
        history: Default::default(),
    }
}

fn rewind_execute_owner(effect: &Effect) -> (event_model::SessionId, u32) {
    let Effect::RewindExecute {
        session_id,
        session_binding_epoch,
        ..
    } = effect
    else {
        panic!("expected rewind execution, got {effect:?}");
    };
    (session_id.clone(), *session_binding_epoch)
}

#[test]
fn late_rewind_success_does_not_change_replacement_session() {
    let mut app = app_mid_inline_edit("edited old prompt");
    let id = AgentId(0);
    let effects = drive_inline_submit_to_execute(&mut app);
    let (session_id, session_binding_epoch) = rewind_execute_owner(&effects[0]);

    let agent = app.agents.get_mut(&id).unwrap();
    agent.bind_session_id(event_model::SessionId::new("replacement-session"));
    assert!(agent.rewind_state.is_none());
    assert!(agent.rewind_read.is_none());
    assert!(agent.rewind_points.is_none());
    assert!(agent.pending_inline_resubmit.is_none());
    assert!(agent.inline_edit.is_none());
    assert_eq!(agent.prompt.text(), "composer draft\nedited old prompt");
    agent.prompt.set_text("replacement draft");
    let before_len = agent.scrollback.len();

    let result = dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id,
            session_binding_epoch,
            response: rewind_success(0, "old prompt"),
        }),
        &mut app,
    );
    assert!(result.is_empty(), "old inline edit must not resubmit");
    let agent = &app.agents[&id];
    assert_eq!(agent.scrollback.len(), before_len);
    assert_eq!(agent.prompt.text(), "replacement draft");
    assert!(agent.rewind_state.is_none());
    assert!(agent.pending_inline_resubmit.is_none());
    assert!(read_toast(&app).contains("Reload it to refresh"));
}

#[test]
fn late_rewind_results_distinguish_rejection_and_unknown_outcome() {
    let mut app = app_mid_inline_edit("edited old prompt");
    let id = AgentId(0);
    let effects = drive_inline_submit_to_execute(&mut app);
    let (session_id, session_binding_epoch) = rewind_execute_owner(&effects[0]);
    let agent = app.agents.get_mut(&id).unwrap();
    agent.unbind_session_id();
    assert_eq!(agent.prompt.text(), "composer draft\nedited old prompt");
    agent.bind_session_id(session_id.clone());
    agent.prompt.set_text("new binding draft");
    let before_len = agent.scrollback.len();

    let mut rejected = rewind_success(0, "old prompt");
    rejected.success = false;
    rejected.error = Some("conflict".into());
    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: session_id.clone(),
            session_binding_epoch,
            response: rejected,
        }),
        &mut app,
    );
    assert!(read_toast(&app).contains("was rejected"));
    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteFailed {
            agent_id: id,
            session_id,
            session_binding_epoch,
            error: "connection closed".into(),
        }),
        &mut app,
    );
    assert!(read_toast(&app).contains("outcome unknown"));
    let agent = &app.agents[&id];
    assert_eq!(agent.scrollback.len(), before_len);
    assert_eq!(agent.prompt.text(), "new binding draft");
    assert!(agent.rewind_state.is_none());
}

#[test]
fn late_rewind_success_is_visible_in_minimal_mode() {
    let mut app = app_mid_inline_edit("edited old prompt");
    let id = AgentId(0);
    let effects = drive_inline_submit_to_execute(&mut app);
    let (session_id, session_binding_epoch) = rewind_execute_owner(&effects[0]);
    app.agents.get_mut(&id).unwrap().unbind_session_id();
    app.screen_mode = crate::app::ScreenMode::Minimal;
    let before_len = app.agents[&id].scrollback.len();

    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id,
            session_binding_epoch,
            response: rewind_success(0, "old prompt"),
        }),
        &mut app,
    );
    let agent = &app.agents[&id];
    assert_eq!(agent.scrollback.len(), before_len + 1);
    assert!(matches!(
        &agent.scrollback.last().unwrap().block,
        RenderBlock::Notice(notice) if notice.text.contains("Reload it to refresh")
    ));
}

fn drive_inline_submit_to_execute(app: &mut AppView) -> Vec<Effect> {
    let id = AgentId(0);
    let effects = dispatch(Action::InlineEditSubmit, app);
    assert!(
        matches!(&effects[0], Effect::FetchRewindPoints { .. }),
        "got {effects:?}"
    );
    dispatch(points_loaded(app, id), app);
    dispatch(Action::RewindConfirm(0), app)
}

#[test]
fn inline_edit_submit_enters_rewind_flow_via_points_fetch() {
    let mut app = app_mid_inline_edit("fix the bug properly");
    let id = AgentId(0);

    let effects = dispatch(Action::InlineEditSubmit, &mut app);

    assert_eq!(effects.len(), 1);
    assert!(matches!(&effects[0], Effect::FetchRewindPoints { .. }));
    let agent = &app.agents[&id];
    let state = agent.rewind_state.as_ref().expect("rewind flow entered");
    assert!(matches!(
        state.phase,
        crate::views::rewind::RewindPhase::Loading
    ));
    assert_eq!(
        state.selected_prompt_index,
        Some(0),
        "pre-targeted at the edited prompt"
    );
    assert!(agent.inline_edit.is_some(), "editor stays open");
    assert!(
        agent.pending_inline_resubmit.is_none(),
        "nothing stashed before an execute"
    );
}

#[test]
fn inline_edit_submit_with_unchanged_text_closes_editor() {
    let mut app = app_mid_inline_edit("fix the bug");
    let id = AgentId(0);
    let effects = dispatch(Action::InlineEditSubmit, &mut app);
    assert!(effects.is_empty());
    assert!(app.agents[&id].inline_edit.is_none());
    assert!(app.agents[&id].rewind_state.is_none());
}

#[test]
fn inline_edit_points_loaded_opens_confirm_over_open_editor() {
    let mut app = app_mid_inline_edit("fix the bug properly");
    let id = AgentId(0);
    dispatch(Action::InlineEditSubmit, &mut app);
    dispatch(points_loaded(&app, id), &mut app);

    let agent = &app.agents[&id];
    assert!(agent.inline_edit.is_some(), "editor stays open");
    assert!(matches!(
        agent.rewind_state.as_ref().unwrap().phase,
        crate::views::rewind::RewindPhase::Confirm {
            target_prompt_index: 0,
            inline_resubmit: true,
            from_picker: false,
            ..
        }
    ));
}

#[test]
fn inline_edit_confirm_success_resubmits_and_closes_editor() {
    let mut app = app_mid_inline_edit("fix the bug properly");
    let id = AgentId(0);
    let exec_effects = drive_inline_submit_to_execute(&mut app);
    assert!(matches!(
        &exec_effects[0],
        Effect::RewindExecute { point, .. } if point.prompt_index == 0 && point.point_id == "point-0"
    ));

    let effects = dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: app.agents[&id].session.session_id.clone().unwrap(),
            session_binding_epoch: app.agents[&id].session_binding_epoch,
            response: rewind_success(0, "fix the bug"),
        }),
        &mut app,
    );

    assert!(
        effects.iter().any(
            |e| matches!(e, Effect::SendPrompt { text, .. } if text == "fix the bug properly")
        ),
        "expected resubmit of edited prompt, got {effects:?}"
    );
    let agent = &app.agents[&id];
    assert!(agent.inline_edit.is_none());
    assert_eq!(agent.prompt.text(), "composer draft");
}

#[test]
fn inline_edit_dismiss_from_confirm_returns_to_editor() {
    let mut app = app_mid_inline_edit("fix the bug properly");
    let id = AgentId(0);
    dispatch(Action::InlineEditSubmit, &mut app);
    dispatch(points_loaded(&app, id), &mut app);
    dispatch(Action::RewindDismiss, &mut app);

    let agent = &app.agents[&id];
    assert!(agent.rewind_state.is_none());
    assert!(agent.inline_edit.is_some());
    assert_eq!(agent.prompt.text(), "composer draft");
}

#[test]
fn inline_edit_busy_submit_cancel_offer_confirm_cancels_and_fetches_points() {
    let mut app = app_mid_inline_edit("fix the bug properly");
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("busy-pid".into());
    }

    let effects = dispatch(Action::InlineEditSubmit, &mut app);
    assert!(effects.is_empty());
    assert!(matches!(
        app.agents[&id].rewind_state.as_ref().unwrap().phase,
        crate::views::rewind::RewindPhase::CancelOffer { .. }
    ));

    let effects = dispatch(Action::RewindCancelOffer, &mut app);
    assert!(matches!(
        effects.as_slice(),
        [Effect::FetchRewindPoints {
            cancel_active: true,
            ..
        }]
    ));
    assert!(matches!(
        app.agents[&id].rewind_state.as_ref().unwrap().phase,
        crate::views::rewind::RewindPhase::Loading
    ));
}

#[test]
fn inline_edit_execute_failure_and_unsuccessful_response_keep_editor_open() {
    let mut app = app_mid_inline_edit("fix the bug properly");
    let id = AgentId(0);
    let effects = drive_inline_submit_to_execute(&mut app);
    let (session_id, session_binding_epoch) = rewind_execute_owner(&effects[0]);

    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteFailed {
            agent_id: id,
            session_id,
            session_binding_epoch,
            error: "boom".into(),
        }),
        &mut app,
    );
    assert!(matches!(
        app.agents[&id].rewind_state.as_ref().unwrap().phase,
        crate::views::rewind::RewindPhase::Error { .. }
    ));
    assert!(app.agents[&id].inline_edit.is_some());

    let mut app2 = app_mid_inline_edit("fix the bug properly");
    let effects2 = drive_inline_submit_to_execute(&mut app2);
    let (sid2, epoch2) = rewind_execute_owner(&effects2[0]);
    let mut failed_resp = rewind_success(0, "fix the bug");
    failed_resp.success = false;
    failed_resp.error = Some("rejected".into());
    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: sid2,
            session_binding_epoch: epoch2,
            response: failed_resp,
        }),
        &mut app2,
    );
    assert!(matches!(
        app2.agents[&id].rewind_state.as_ref().unwrap().phase,
        crate::views::rewind::RewindPhase::Error { .. }
    ));
    assert!(app2.agents[&id].inline_edit.is_some());
}

#[test]
fn inline_edit_resubmit_sends_slash_text_literally() {
    let mut app = app_mid_inline_edit("/etc/hosts is wrong, fix it");
    let id = AgentId(0);
    drive_inline_submit_to_execute(&mut app);

    let effects = dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: app.agents[&id].session.session_id.clone().unwrap(),
            session_binding_epoch: app.agents[&id].session_binding_epoch,
            response: rewind_success(0, "fix the bug"),
        }),
        &mut app,
    );

    assert!(
        effects.iter().any(
            |e| matches!(e, Effect::SendPrompt { text, .. } if text == "/etc/hosts is wrong, fix it")
        ),
        "slash-lookalike edit must be sent as a prompt, got {effects:?}"
    );
}

#[test]
fn inline_edit_rewind_success_after_view_switch_appends_to_draft() {
    let mut app = app_mid_inline_edit("fix the bug properly");
    let id = AgentId(0);
    drive_inline_submit_to_execute(&mut app);
    app.active_view = ActiveView::Welcome;

    let effects = dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: app.agents[&id].session.session_id.clone().unwrap(),
            session_binding_epoch: app.agents[&id].session_binding_epoch,
            response: rewind_success(0, "fix the bug"),
        }),
        &mut app,
    );

    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, Effect::SendPrompt { .. })),
        "no resubmit while the view is elsewhere, got {effects:?}"
    );
    let agent = &app.agents[&id];
    assert_eq!(
        agent.prompt.text(),
        "composer draft\nfix the bug properly",
        "draft preserved, edited text appended"
    );
    assert!(agent.inline_edit.is_none(), "editor closed on success");
}

#[test]
fn inline_edit_view_switch_preserves_image_draft_when_appending_resubmit() {
    let mut app = app_mid_inline_edit("fix the bug properly");
    let id = AgentId(0);
    let draft_text = {
        let agent = app.agents.get_mut(&id).unwrap();
        let end = agent.prompt.text().len();
        agent.prompt.set_cursor(end);
        agent
            .prompt
            .insert_image(crate::prompt_images::from_clipboard_data(
                &crate::clipboard::ImageData {
                    data: vec![1, 2, 3],
                    mime_type: "image/png".into(),
                },
            ))
            .unwrap();
        agent.prompt.text().to_owned()
    };
    drive_inline_submit_to_execute(&mut app);
    app.active_view = ActiveView::Welcome;

    let effects = dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: app.agents[&id].session.session_id.clone().unwrap(),
            session_binding_epoch: app.agents[&id].session_binding_epoch,
            response: rewind_success(0, "fix the bug"),
        }),
        &mut app,
    );

    assert!(
        effects
            .iter()
            .all(|effect| !matches!(effect, Effect::SendPrompt { .. }))
    );
    let agent = app.agents.get_mut(&id).unwrap();
    assert_eq!(
        agent.prompt.text(),
        format!("{draft_text}\nfix the bug properly")
    );
    let restored_image_ids = agent
        .prompt
        .textarea
        .elements()
        .iter()
        .filter(|element| element.kind == crate::views::prompt_widget::KIND_IMAGE)
        .map(|element| element.id)
        .collect::<Vec<_>>();
    assert_eq!(
        restored_image_ids.len(),
        1,
        "restored draft must retain one image chip",
    );
    let images = agent.prompt.drain_images();
    assert_eq!(images.len(), 1, "reconciliation must retain the image");
    assert_eq!(
        images[0].element_id, restored_image_ids[0],
        "restored image must bind to the re-registered chip element",
    );
}

#[test]
fn stacked_rewinds_each_get_their_own_pid_and_orphans_drop_independently() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    dispatch(Action::SendPrompt("a".into()), &mut app);
    let pid_a = app.agents[&id].session.current_prompt_id.clone();
    dispatch(Action::CancelTurn, &mut app);
    confirm_prompt_withdrawal(&mut app, id);
    dispatch(Action::SendPrompt("b".into()), &mut app);
    let pid_b = app.agents[&id].session.current_prompt_id.clone();
    dispatch(Action::CancelTurn, &mut app);
    confirm_prompt_withdrawal(&mut app, id);
    assert_ne!(pid_a, pid_b);
    assert!(app.agents[&id].session.current_prompt_id.is_none());

    let pr = |pid: &Option<String>| {
        Action::TaskComplete(TaskResult::PromptResponse {
            agent_id: id,
            result: Ok(event_model::PromptResponse::new(event_model::StopReason::Cancelled)
                .meta(serde_json::json!({ "promptId": pid }).as_object().cloned())),
            http_status: None,
            prompt_id: None,
        })
    };
    dispatch(pr(&pid_a), &mut app);
    dispatch(pr(&pid_b), &mut app);
    assert_eq!(app.agents[&id].scrollback.len(), 0);
    assert!(app.agents[&id].session.state.is_idle());
}

fn user_block(text: &str, pi: Option<usize>) -> RenderBlock {
    let mut b = UserPromptBlock::new(text);
    b.prompt_index = pi;
    RenderBlock::UserPrompt(b)
}

#[test]
fn rewind_success_truncation_releases_retained_memory() {
    use crate::memory_release::test_support as mem_test;
    mem_test::install_counting_hook();

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    if let Some(agent) = app.agents.get_mut(&id) {
        agent.scrollback.push_block(user_block("alpha", Some(0)));
        agent.scrollback.push_block(RenderBlock::agent_message("a"));
    }

    let len_before = app.agents[&id].scrollback.len();
    let before = mem_test::calls();
    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: app.agents[&id].session.session_id.clone().unwrap(),
            session_binding_epoch: app.agents[&id].session_binding_epoch,
            response: rewind_success(0, "alpha"),
        }),
        &mut app,
    );
    assert!(
        app.agents[&id].scrollback.len() < len_before,
        "conversation rewind must truncate entries"
    );
    assert_eq!(
        mem_test::calls(),
        before + 1,
        "the rewound tail dropped — exactly one purge"
    );
}

#[test]
fn rewind_beyond_the_loaded_page_replaces_history_and_restores_the_selected_prompt() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let agent = app.agents.get_mut(&id).unwrap();
    agent
        .scrollback
        .push_block(user_block("discarded", Some(8)));
    let mut response = rewind_success(3, "target original");
    response.history = grow_runtime::HistoryMeta {
        total_messages: 6,
        total_turns: 3,
        latest_index: Some(11),
    };
    let complete = Action::TaskComplete(TaskResult::RewindExecuteComplete {
        agent_id: id,
        session_id: agent.session.session_id.clone().unwrap(),
        session_binding_epoch: agent.session_binding_epoch,
        response,
    });
    let effects = dispatch(complete, &mut app);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::ReadHistoryPage {
            query: grow_runtime::HistoryPageQuery::Before {
                before_index: 12,
                ..
            },
            ..
        }
    )));
    let agent = &app.agents[&id];
    assert_eq!(agent.scrollback.len(), 0);
    assert_eq!(agent.prompt.text(), "target original");
}

#[test]
fn rewind_success_toasts_in_full_tui_and_commits_system_block_in_minimal() {
    let response = crate::views::rewind::RewindResponse {
        success: true,
        target_prompt_index: 0,
        error: None,
        prompt_text: None,
        history: Default::default(),
    };

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    if let Some(agent) = app.agents.get_mut(&id) {
        agent.scrollback.push_block(user_block("alpha", Some(0)));
        agent.scrollback.push_block(RenderBlock::agent_message("a"));
    }
    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: app.agents[&id].session.session_id.clone().unwrap(),
            session_binding_epoch: app.agents[&id].session_binding_epoch,
            response: response.clone(),
        }),
        &mut app,
    );
    assert_eq!(
        app.agents[&id].toast.as_ref().map(|(m, _)| m.as_str()),
        Some("Reverted conversation")
    );
    assert_eq!(
        app.agents[&id].scrollback.len(),
        0,
        "the confirmation must not land in scrollback in the full TUI"
    );

    let mut app = test_app_with_agent();
    app.screen_mode = crate::app::ScreenMode::Minimal;
    dispatch(
        Action::TaskComplete(TaskResult::RewindExecuteComplete {
            agent_id: id,
            session_id: app.agents[&id].session.session_id.clone().unwrap(),
            session_binding_epoch: app.agents[&id].session_binding_epoch,
            response,
        }),
        &mut app,
    );
    assert!(app.agents[&id].toast.is_none());
    assert_eq!(last_system_text(&app, id), "Reverted conversation");
}

#[test]
fn rewind_back_from_confirmation_returns_to_picker_on_selected_turn() {
    use crate::views::rewind::RewindPhase;
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().rewind_points =
        Some(vec![rewind_point(0), rewind_point(2), rewind_point(4)]);
    dispatch(Action::RewindPickerSelect(2), &mut app);
    assert!(matches!(
        app.agents[&id].rewind_state.as_ref().unwrap().phase,
        RewindPhase::Confirm {
            target_prompt_index: 2,
            from_picker: true,
            ..
        }
    ));
    dispatch(Action::RewindBackToPicker, &mut app);
    match &app.agents[&id].rewind_state.as_ref().unwrap().phase {
        RewindPhase::Picker { points, selected } => {
            assert_eq!(points[*selected].prompt_index, 2);
        }
        other => panic!("expected picker, got {other:?}"),
    }
}

#[test]
fn primary_path_returns_correct_idx_for_each_prompt() {
    let mut sb = ScrollbackState::new();
    let alpha = sb.push_block(user_block("alpha", Some(0)));
    sb.push_block(RenderBlock::agent_message("a"));
    let bravo = sb.push_block(user_block("bravo", Some(1)));
    sb.push_block(RenderBlock::agent_message("b"));
    let charlie = sb.push_block(user_block("charlie", Some(2)));
    sb.push_block(RenderBlock::agent_message("c"));

    let alpha_idx = sb.index_of_id(alpha).unwrap();
    let bravo_idx = sb.index_of_id(bravo).unwrap();
    let charlie_idx = sb.index_of_id(charlie).unwrap();

    assert_eq!(
        find_user_prompt_entry_for_shell_index(&sb, 0),
        Some(alpha_idx)
    );
    assert_eq!(
        find_user_prompt_entry_for_shell_index(&sb, 1),
        Some(bravo_idx)
    );
    assert_eq!(
        find_user_prompt_entry_for_shell_index(&sb, 2),
        Some(charlie_idx)
    );
}

#[test]
fn fallback_path_skips_interjections() {
    let mut sb = ScrollbackState::new();
    let alpha = sb.push_block(user_block("alpha", None));
    sb.push_block(RenderBlock::agent_message("a"));
    sb.push_block(RenderBlock::interjection_prompt("mid-turn steer"));
    sb.push_block(RenderBlock::agent_message("a2"));
    let bravo = sb.push_block(user_block("bravo", None));

    let alpha_idx = sb.index_of_id(alpha).unwrap();
    let bravo_idx = sb.index_of_id(bravo).unwrap();

    assert_eq!(
        find_user_prompt_entry_for_shell_index(&sb, 0),
        Some(alpha_idx)
    );
    assert_eq!(
        find_user_prompt_entry_for_shell_index(&sb, 1),
        Some(bravo_idx),
        "index 1 must map to the next real prompt, not the interjection"
    );
}

#[test]
fn shell_prompt_index_at_resolves_interjection_to_enclosing_turn() {
    use super::super::rewind::shell_prompt_index_at;

    let mut sb = ScrollbackState::new();
    sb.push_block(user_block("alpha", Some(0)));
    sb.push_block(RenderBlock::agent_message("a"));
    let ij = sb.push_block(RenderBlock::interjection_prompt("mid-turn steer"));
    sb.push_block(RenderBlock::agent_message("a2"));
    sb.push_block(user_block("bravo", Some(1)));

    let ij_idx = sb.index_of_id(ij).unwrap();
    assert_eq!(shell_prompt_index_at(&sb, ij_idx), Some(0));
    assert_eq!(shell_prompt_index_at(&sb, ij_idx + 1), Some(0));
}

#[test]
fn shell_prompt_index_at_counting_fallback_skips_interjections() {
    use super::super::rewind::shell_prompt_index_at;

    let mut sb = ScrollbackState::new();
    sb.push_block(user_block("alpha", None));
    sb.push_block(RenderBlock::interjection_prompt("steer"));
    let bravo = sb.push_block(user_block("bravo", None));

    let bravo_idx = sb.index_of_id(bravo).unwrap();
    assert_eq!(shell_prompt_index_at(&sb, bravo_idx), Some(1));
}

#[test]
fn fallback_path_returns_correct_idx_when_prompt_index_is_none() {
    let mut sb = ScrollbackState::new();
    let alpha = sb.push_block(user_block("alpha", None));
    sb.push_block(RenderBlock::agent_message("a"));
    let bravo = sb.push_block(user_block("bravo", None));
    sb.push_block(RenderBlock::agent_message("b"));
    let charlie = sb.push_block(user_block("charlie", None));
    sb.push_block(RenderBlock::agent_message("c"));

    let alpha_idx = sb.index_of_id(alpha).unwrap();
    let bravo_idx = sb.index_of_id(bravo).unwrap();
    let charlie_idx = sb.index_of_id(charlie).unwrap();

    assert_eq!(
        find_user_prompt_entry_for_shell_index(&sb, 0),
        Some(alpha_idx)
    );
    assert_eq!(
        find_user_prompt_entry_for_shell_index(&sb, 1),
        Some(bravo_idx)
    );
    assert_eq!(
        find_user_prompt_entry_for_shell_index(&sb, 2),
        Some(charlie_idx)
    );
}
