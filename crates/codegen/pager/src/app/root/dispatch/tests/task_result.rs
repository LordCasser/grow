//! Tests for async task-result application arms.

use super::super::task_result::{
    X11_PRIMARY_PASTE_HINT, maybe_show_x11_primary_paste_hint, show_clipboard_failure,
    wrap_host_image_request_eligible,
};
use super::*;
use crate::app::actions::ListScope;
use crate::app::root::dispatch::ctx::find_agent_view_by_session_id;
use crate::app::root::dispatch::session::load::dispatch_load_session;

#[test]
fn bash_command_mid_turn_queues_locally_until_terminal_drain() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.start_turn(&mut agent.scrollback);
        agent.session.current_prompt_id = Some("p1".into());
        agent.session.turn_started_at = Some(Instant::now());
    }

    let effects = dispatch(Action::SendBashCommand("printf hi".into()), &mut app);
    assert!(
        effects.is_empty(),
        "mid-turn bash must wait in the local queue, got {effects:?}"
    );
    let agent = &app.agents[&id];
    assert_eq!(agent.session.pending_prompts.len(), 1);
    assert_eq!(
        agent.session.pending_prompts.front().unwrap().kind,
        crate::app::session::QueueEntryKind::BashCommand
    );
    assert!(
        agent.session.shared_queue.is_empty(),
        "local bash must not synthesize a server queue echo"
    );

    let outcome = app
        .agents
        .get_mut(&id)
        .unwrap()
        .finalize_turn_from_durable_terminal("p1", Some("end_turn"), None);
    assert!(matches!(
        outcome.apply,
        crate::app::agent_view::turn_completion::TerminalApply::ViewerFinalized
    ));
    app.pending_effects.clear();
    app.apply_terminal_outcome(outcome, id, true);
    assert!(
        app.pending_effects.iter().any(|effect| matches!(
            effect,
            Effect::SendBashCommand { command, .. } if command == "printf hi"
        )),
        "terminal drain must promote the queued bash row: {:?}",
        app.pending_effects
    );
    assert_eq!(app.agents[&id].session.pending_prompts.len(), 0);
}

#[test]
fn durable_terminal_outcome_schedules_prompt_suggestion_once() {
    crate::appearance::cache::set_prompt_suggestions(true);
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.start_turn(&mut agent.scrollback);
        agent.session.current_prompt_id = Some("p1".into());
        agent.session.turn_started_at = Some(Instant::now());
    }
    let outcome = app
        .agents
        .get_mut(&id)
        .unwrap()
        .finalize_turn_from_durable_terminal("p1", Some("end_turn"), None);
    assert!(matches!(
        outcome.apply,
        crate::app::agent_view::turn_completion::TerminalApply::ViewerFinalized
    ));
    assert!(outcome.suggestion_eligible);

    app.pending_effects.clear();
    app.apply_terminal_outcome(outcome, id, true);
    let fetches: Vec<_> = app
        .pending_effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::FetchPromptSuggestion {
                agent_id,
                generation,
                ..
            } => Some((*agent_id, *generation)),
            _ => None,
        })
        .collect();
    assert_eq!(
        fetches.len(),
        1,
        "durable terminal win must schedule exactly one suggestion fetch: {:?}",
        app.pending_effects
    );
    assert_eq!(fetches[0].0, id);

    let duplicate = app
        .agents
        .get_mut(&id)
        .unwrap()
        .finalize_turn_from_durable_terminal("p1", Some("end_turn"), None);
    assert!(!duplicate.suggestion_eligible);
    app.pending_effects.clear();
    app.apply_terminal_outcome(duplicate, id, true);
    assert!(
        !app.pending_effects
            .iter()
            .any(|effect| matches!(effect, Effect::FetchPromptSuggestion { .. })),
        "duplicate terminal must not schedule another suggestion fetch"
    );
}

#[test]
fn plan_details_load_full_artifact_without_cached_body_and_preserve_todos() {
    use tools::implementations::grow_build::plan_control::PlanArtifactQueryResponse;
    use tools::implementations::grow_build::todo::{TodoItem, TodoPriority, TodoStatus};

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let agent = app.agents.get_mut(&id).unwrap();
    agent.session.plan_mode_active = true;
    agent.session.plan_phase = Some("executing".into());
    agent.todo.update_todos(vec![TodoItem {
        content: "verify the approved work".into(),
        priority: TodoPriority::Medium,
        status: TodoStatus::InProgress,
        meta: None,
    }]);
    assert!(agent.plan_artifact_preview.is_none());
    assert!(agent.plan_approval_view.is_none());

    let pending = dispatch(Action::ShowPlan, &mut app);
    let [
        Effect::QueryPlanArtifact {
            session_id,
            binding_epoch,
            request_id,
            ..
        },
    ] = pending.as_slice()
    else {
        panic!("Plan details must query the canonical artifact: {pending:?}");
    };
    let content = "# Approved plan\n\n## Implementation\n\nPreserve the session owner.\n\n## Verification\n\nCheck real tool dispatch.";
    let effects = dispatch_task_result(
        TaskResult::PlanArtifactResolved {
            agent_id: id,
            session_id: session_id.clone(),
            binding_epoch: *binding_epoch,
            request_id: *request_id,
            result: Ok(PlanArtifactQueryResponse {
                session_id: session_id.0.to_string(),
                submission_id: 7,
                retained: false,
                artifact_revision: 3,
                artifact_hash: blake3::hash(content.as_bytes()).to_hex().to_string(),
                plan_content: content.into(),
                completion_report: None,
            }),
        },
        &mut app,
    );
    assert!(
        effects.is_empty(),
        "viewing cannot submit approval or start execution"
    );
    let agent = app.agents.get_mut(&id).unwrap();
    assert!(agent.line_viewer.is_some());
    assert_eq!(
        agent.plan_artifact_preview.as_ref().unwrap().plan_content,
        content
    );
    assert_eq!(agent.todo.counts().in_progress, 1);
    agent.cancel_line_viewer();
    assert_eq!(agent.todo.counts().in_progress, 1);

    let pending = dispatch(Action::ShowPlan, &mut app);
    let [
        Effect::QueryPlanArtifact {
            session_id,
            binding_epoch,
            request_id,
            ..
        },
    ] = pending.as_slice()
    else {
        panic!("each open must use the current artifact identity");
    };
    dispatch_task_result(
        TaskResult::PlanArtifactResolved {
            agent_id: id,
            session_id: session_id.clone(),
            binding_epoch: *binding_epoch,
            request_id: *request_id,
            result: Err("no plan artifact is available".into()),
        },
        &mut app,
    );
    assert!(
        app.agents[&id].line_viewer.is_none(),
        "a failed query must not open a stale body"
    );
    assert_eq!(app.agents[&id].todo.counts().in_progress, 1);
}

#[test]
fn closed_plan_preview_rejects_late_reads_after_close_reopen_and_rebind() {
    use tools::implementations::grow_build::plan_control::PlanArtifactQueryResponse;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let session_id = app.agents[&id].session.session_id.clone().unwrap();
    let binding_epoch = app.agents[&id].session_binding_epoch;
    let response = |revision, content: &str| PlanArtifactQueryResponse {
        session_id: session_id.0.to_string(),
        submission_id: revision,
        retained: true,
        artifact_revision: revision,
        artifact_hash: blake3::hash(content.as_bytes()).to_hex().to_string(),
        plan_content: content.into(),
        completion_report: None,
    };
    app.agents
        .get_mut(&id)
        .unwrap()
        .resolve_plan_preview(response(1, "original plan"))
        .unwrap();

    let pending = dispatch(Action::ShowPlan, &mut app);
    let [
        Effect::QueryPlanArtifact {
            request_id: old_request,
            ..
        },
    ] = pending.as_slice()
    else {
        panic!("expected an asynchronous canonical read: {pending:?}");
    };
    app.agents.get_mut(&id).unwrap().cancel_line_viewer();
    dispatch_task_result(
        TaskResult::PlanArtifactResolved {
            agent_id: id,
            session_id: session_id.clone(),
            binding_epoch,
            request_id: *old_request,
            result: Ok(response(1, "original plan")),
        },
        &mut app,
    );
    assert!(
        app.agents[&id].line_viewer.is_none(),
        "a closed preview must stay closed"
    );

    let reopened = dispatch(Action::ShowPlan, &mut app);
    let [
        Effect::QueryPlanArtifact {
            request_id: current_request,
            ..
        },
    ] = reopened.as_slice()
    else {
        panic!("expected a fresh canonical read: {reopened:?}");
    };
    dispatch_task_result(
        TaskResult::PlanArtifactResolved {
            agent_id: id,
            session_id: session_id.clone(),
            binding_epoch,
            request_id: *current_request,
            result: Ok(response(2, "updated plan")),
        },
        &mut app,
    );
    for (epoch, request_id) in [
        (binding_epoch, *old_request),
        (binding_epoch.wrapping_add(1), *current_request),
    ] {
        dispatch_task_result(
            TaskResult::PlanArtifactResolved {
                agent_id: id,
                session_id: session_id.clone(),
                binding_epoch: epoch,
                request_id,
                result: Ok(response(1, "original plan")),
            },
            &mut app,
        );
        let current = app.agents[&id].plan_artifact_preview.as_ref().unwrap();
        assert_eq!(current.artifact_revision, 2);
        assert_eq!(current.plan_content, "updated plan");
    }
}

#[test]
fn completed_plan_clear_retires_a_pending_preview_response() {
    use tools::implementations::grow_build::plan_control::PlanArtifactQueryResponse;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let session_id = app.agents[&id].session.session_id.clone().unwrap();
    let response_session_id = session_id.0.to_string();
    let binding_epoch = app.agents[&id].session_binding_epoch;
    let plan = "# completed plan";
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.plan_completed = true;
        agent
            .resolve_plan_preview(PlanArtifactQueryResponse {
                session_id: session_id.0.to_string(),
                submission_id: 3,
                retained: false,
                artifact_revision: 2,
                artifact_hash: blake3::hash(plan.as_bytes()).to_hex().to_string(),
                plan_content: plan.into(),
                completion_report: Some("# completed report".into()),
            })
            .unwrap();
    }

    let pending = dispatch(Action::ShowPlan, &mut app);
    let [Effect::QueryPlanArtifact { request_id, .. }] = pending.as_slice() else {
        panic!("expected pending completed-plan query: {pending:?}");
    };
    app.agents
        .get_mut(&id)
        .unwrap()
        .clear_completed_plan_details();

    dispatch_task_result(
        TaskResult::PlanArtifactResolved {
            agent_id: id,
            session_id: session_id.clone(),
            binding_epoch,
            request_id: *request_id,
            result: Ok(PlanArtifactQueryResponse {
                session_id: response_session_id,
                submission_id: 3,
                retained: false,
                artifact_revision: 2,
                artifact_hash: blake3::hash(plan.as_bytes()).to_hex().to_string(),
                plan_content: plan.into(),
                completion_report: Some("# completed report".into()),
            }),
        },
        &mut app,
    );
    assert!(app.agents[&id].plan_artifact_preview.is_none());
    assert!(app.agents[&id].line_viewer.is_none());
}

#[test]
fn exit_suspension_requires_confirmation_and_retries_with_a_new_identity() {
    let mut app = test_app_with_agent();
    let first = dispatch(Action::RestartForUpdate, &mut app);
    let first_id = match first.as_slice() {
        [Effect::SuspendForExit { exit_id }] => exit_id.clone(),
        _ => panic!("expected exit suspension request, got {first:?}"),
    };
    assert!(!app.restart_for_update);

    assert!(
        dispatch_task_result(
            TaskResult::ExitSuspensionResolved {
                exit_id: first_id.clone(),
                result: Err("saved, but writer has not exited".into()),
            },
            &mut app,
        )
        .is_empty()
    );
    let exit = app.exit_suspension.as_ref().unwrap();
    match &exit.phase {
        crate::app::root::ExitSuspensionPhase::Unconfirmed { error } => {
            assert!(error.contains("writer has not exited"));
        }
        other => panic!("expected visible unconfirmed state, got {other:?}"),
    }
    assert!(!app.restart_for_update);

    let retry = dispatch(Action::RetryExitSuspension, &mut app);
    let retry_id = match retry.as_slice() {
        [Effect::SuspendForExit { exit_id }] => exit_id.clone(),
        _ => panic!("expected explicit retry request, got {retry:?}"),
    };
    assert_ne!(retry_id, first_id);
    assert!(app.exit_suspension.as_ref().unwrap().restart_for_update);

    // A late response to the previous request cannot quit the app.
    assert!(
        dispatch_task_result(
            TaskResult::ExitSuspensionResolved {
                exit_id: first_id,
                result: Ok(()),
            },
            &mut app,
        )
        .is_empty()
    );
    assert!(!app.restart_for_update);

    let effects = dispatch_task_result(
        TaskResult::ExitSuspensionResolved {
            exit_id: retry_id,
            result: Ok(()),
        },
        &mut app,
    );
    assert!(effects.iter().any(|effect| matches!(effect, Effect::Quit)));
    assert!(app.restart_for_update);
    assert!(app.exit_suspension.is_none());
}

#[test]
fn confirmed_quit_input_retries_unconfirmed_exit_and_ignores_old_result() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    let mut app = test_app_with_agent();
    let mut actions = crate::actions::default_actions(crate::app::ScreenMode::Fullscreen);
    for def in &mut actions {
        if def.id == crate::actions::ActionId::Quit {
            def.default_key = crate::key!('q', CONTROL);
            def.alt_keys = vec![crate::key!('d', CONTROL)];
        }
    }
    app.registry = crate::actions::ActionRegistry::new(actions);
    let ctrl_d = Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));

    assert!(matches!(
        app.handle_input(&ctrl_d),
        crate::app::root::InputOutcome::Changed
    ));
    let effects = match app.handle_input(&ctrl_d) {
        crate::app::root::InputOutcome::Action(action) => dispatch(action, &mut app),
        other => panic!("confirmed quit should dispatch, got {other:?}"),
    };
    let [Effect::SuspendForExit { exit_id: old_id }] = effects.as_slice() else {
        panic!("expected initial suspension request, got {effects:?}");
    };
    let old_id = old_id.clone();
    dispatch_task_result(
        TaskResult::ExitSuspensionResolved {
            exit_id: old_id.clone(),
            result: Err("writer has not exited".into()),
        },
        &mut app,
    );

    assert!(matches!(
        app.handle_input(&ctrl_d),
        crate::app::root::InputOutcome::Changed
    ));
    let retry_effects = match app.handle_input(&ctrl_d) {
        crate::app::root::InputOutcome::Action(action) => dispatch(action, &mut app),
        other => panic!("second quit press should dispatch retry, got {other:?}"),
    };
    let [Effect::SuspendForExit { exit_id: retry_id }] = retry_effects.as_slice() else {
        panic!("expected retry suspension request, got {retry_effects:?}");
    };
    let retry_id = retry_id.clone();
    assert_ne!(retry_id, old_id);

    assert!(
        dispatch_task_result(
            TaskResult::ExitSuspensionResolved {
                exit_id: old_id,
                result: Ok(()),
            },
            &mut app,
        )
        .is_empty()
    );
    assert_eq!(app.exit_suspension.as_ref().unwrap().exit_id, retry_id);
    let effects = dispatch_task_result(
        TaskResult::ExitSuspensionResolved {
            exit_id: retry_id,
            result: Ok(()),
        },
        &mut app,
    );
    assert!(effects.iter().any(|effect| matches!(effect, Effect::Quit)));
    assert!(app.exit_suspension.is_none());
}

#[test]
fn force_quit_is_available_while_waiting_and_after_unconfirmed_suspension() {
    for unconfirmed in [false, true] {
        let mut app = test_app_with_agent();
        assert!(dispatch(Action::ForceQuit, &mut app).is_empty());
        let pending = dispatch(Action::Quit, &mut app);
        let [Effect::SuspendForExit { exit_id }] = pending.as_slice() else {
            panic!("expected suspension request, got {pending:?}");
        };
        if unconfirmed {
            assert!(
                dispatch_task_result(
                    TaskResult::ExitSuspensionResolved {
                        exit_id: exit_id.clone(),
                        result: Err("not confirmed".into()),
                    },
                    &mut app,
                )
                .is_empty()
            );
        }

        let effects = dispatch(Action::ForceQuit, &mut app);
        assert!(matches!(effects.last(), Some(Effect::Quit)));
        assert!(app.exit_suspension.is_none());
    }
}

#[test]
fn late_queue_hold_ack_releases_the_confirmed_server_hold() {
    let mut app = test_app_with_agent();
    let agent_id = AgentId(0);
    let session_id = app.agents[&agent_id].session.session_id.clone().unwrap();
    let binding_epoch = app.agents[&agent_id].session_binding_epoch;

    let effects = dispatch_task_result(
        TaskResult::QueueControlResolved {
            agent_id,
            session_id: session_id.clone(),
            binding_epoch,
            operation: crate::app::actions::QueueControlOperation::Hold,
            id: "queued-1".into(),
            expected_version: 3,
            edit_id: Some("old-edit".into()),
            result: Ok(crate::app::actions::QueueControlWire {
                applied: true,
                version: Some(3),
                reason: None,
            }),
        },
        &mut app,
    );
    assert!(matches!(
        effects.as_slice(),
        [crate::app::actions::Effect::QueueReleaseEdit {
            session_id: sid,
            id,
            expected_version: 3,
            edit_id,
            ..
        }] if sid == &session_id && id == "queued-1" && edit_id == "old-edit"
    ));

    // A lost response does not prove the server rejected the hold. Releasing
    // the same edit identity is safe even if the request never arrived.
    let effects = dispatch_task_result(
        TaskResult::QueueControlResolved {
            agent_id,
            session_id: session_id.clone(),
            binding_epoch,
            operation: crate::app::actions::QueueControlOperation::Hold,
            id: "queued-1".into(),
            expected_version: 3,
            edit_id: Some("uncertain-edit".into()),
            result: Err("connection lost".into()),
        },
        &mut app,
    );
    assert!(matches!(
        effects.as_slice(),
        [crate::app::actions::Effect::QueueReleaseEdit { edit_id, .. }]
            if edit_id == "uncertain-edit"
    ));
}

fn doctor_target(app: &AppView, id: AgentId) -> crate::app::actions::DoctorFixTarget {
    let agent = &app.agents[&id];
    crate::app::actions::DoctorFixTarget {
        agent_id: id,
        session_id: agent.session.session_id.clone(),
        session_binding_epoch: agent.session_binding_epoch,
        cwd: agent.session.cwd.clone(),
    }
}

fn begin_model_control(
    app: &mut AppView,
    id: AgentId,
    model_id: grow_runtime::types::ModelId,
    effort: Option<grow_runtime::ReasoningEffort>,
) -> crate::app::session::SessionControlToken {
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .enqueue_control(crate::app::session::PendingSessionControl::Model {
            model_id: model_id.clone(),
            effort,
            effort_patch: false,
        })
        .expect("model control admitted")
        .0
}

#[test]
fn child_slash_rejection_is_rendered_in_the_child_view() {
    let mut app = test_app_with_agent();
    let root_id = AgentId(0);
    let child_sid = event_model::SessionId::new("child-command-session");
    let child = AgentView::new(
        make_test_agent_session(&app, root_id, child_sid.0.as_ref()),
        ScrollbackState::new(),
    );
    let root_len = app.agents[&root_id].scrollback.len();
    app.agents
        .get_mut(&root_id)
        .unwrap()
        .subagent_views
        .insert(child_sid.0.to_string(), Box::new(child));

    dispatch_task_result(
        TaskResult::SlashCommandExecuted {
            agent_id: root_id,
            session_id: child_sid.clone(),
            request: crate::slash::HostCommandRequest::new(
                "/goal child",
                "Run a child goal command",
            ),
            receipt: None,
            error: Some(event_model::Error::invalid_request().data("command unavailable")),
        },
        &mut app,
    );

    let root = &app.agents[&root_id];
    assert_eq!(root.scrollback.len(), root_len);
    let child = &root.subagent_views[child_sid.0.as_ref()];
    let entry = child
        .scrollback
        .iter_entries()
        .last()
        .expect("child Notice")
        .1;
    assert!(matches!(
        &entry.block,
        RenderBlock::Notice(notice)
            if notice.category == crate::scrollback::blocks::NoticeCategory::Command
                && notice.tone == crate::scrollback::blocks::NoticeTone::Error
                && notice.text.contains("command unavailable")
    ));
}

#[test]
fn slash_command_executed_receipt_renders_success_command_notice() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = event_model::SessionId::new("sess-goal-ok");
    app.agents.get_mut(&id).unwrap().session.session_id = Some(sid.clone());

    dispatch_task_result(
        TaskResult::SlashCommandExecuted {
            agent_id: id,
            session_id: sid,
            request: crate::slash::HostCommandRequest::new("/goal status", "Goal status"),
            receipt: Some("No active Goal in this session.".into()),
            error: None,
        },
        &mut app,
    );

    let entry = app.agents[&id]
        .scrollback
        .iter_entries()
        .last()
        .expect("receipt notice")
        .1;
    assert!(matches!(
        &entry.block,
        RenderBlock::Notice(notice)
            if notice.category == crate::scrollback::blocks::NoticeCategory::Command
                && notice.tone == crate::scrollback::blocks::NoticeTone::Success
                && notice.text == "No active Goal in this session."
    ));
}

#[test]
fn compact_rpc_acknowledgement_does_not_append_another_completion() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let baseline = app.agents[&id].scrollback.len();
    for track_foreground in [false, true] {
        if track_foreground {
            app.agents
                .get_mut(&id)
                .unwrap()
                .session
                .start_command(crate::app::session::AgentCommand::Compact);
        }
        dispatch_task_result(
            TaskResult::CompactComplete {
                agent_id: id,
                track_foreground,
                result: Ok(crate::app::actions::CompactRequestStatus::Completed),
            },
            &mut app,
        );
        assert_eq!(app.agents[&id].scrollback.len(), baseline);
    }
}

#[test]
fn behavior_transport_failure_keeps_first_prompt_local_and_retryable() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let (session_id, control_token) = match dispatch(
        Action::SetBehaviorThenPrompt {
            mode: tools::types::BehaviorId::Plan,
            prompt: Some("keep this prompt".into()),
        },
        &mut app,
    )
    .as_slice()
    {
        [
            Effect::SwitchBehavior {
                session_id,
                control_token,
                mode: tools::types::BehaviorId::Plan,
                ..
            },
        ] => (session_id.clone(), *control_token),
        other => panic!("expected serialized Plan control, got {other:?}"),
    };
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .defer_authoritative_agent_change("remote-agent".into());

    let effects = dispatch(
        Action::TaskComplete(TaskResult::SwitchBehaviorComplete {
            agent_id: id,
            session_id,
            control_token,
            mode: tools::types::BehaviorId::Plan,
            result: Err(local_control_failure("transport unavailable")),
        }),
        &mut app,
    );

    assert!(effects.is_empty());
    assert_eq!(app.agents[&id].session.pending_prompts.len(), 1);
    assert_eq!(
        app.agents[&id].session.deferred_session_mode,
        Some(tools::types::BehaviorId::Plan)
    );
    assert_eq!(app.agents[&id].session.agent_name(), Some("remote-agent"));
    assert!(matches!(
        dispatch(
            Action::SetBehaviorMode(tools::types::BehaviorId::Plan),
            &mut app
        )
        .as_slice(),
        [Effect::SwitchBehavior {
            mode: tools::types::BehaviorId::Plan,
            ..
        }]
    ));
    assert_eq!(app.agents[&id].session.pending_prompts.len(), 1);
}

#[test]
fn superseded_behavior_rpc_clears_only_the_matching_local_correlation() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let (session_id, control_token) = match dispatch(
        Action::SetBehaviorMode(tools::types::BehaviorId::Plan),
        &mut app,
    )
    .as_slice()
    {
        [
            Effect::SwitchBehavior {
                session_id,
                control_token,
                ..
            },
        ] => (session_id.clone(), *control_token),
        other => panic!("expected Behavior control, got {other:?}"),
    };
    let before = app.agents[&id].scrollback.len();
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SwitchBehaviorComplete {
            agent_id: id,
            session_id,
            control_token,
            mode: tools::types::BehaviorId::Plan,
            result: Ok(ControlRpcOutcome::Superseded),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(!app.agents[&id].session.controls_pending());
    assert_eq!(app.agents[&id].scrollback.len(), before);
}

#[test]
fn trajectory_post_ready_failure_is_visible() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    let effects = dispatch(
        Action::TaskComplete(TaskResult::TrajectoryRuntimeEnded {
            agent_id: id,
            message: "Trajectory debugger stopped (exit status: 1)".into(),
        }),
        &mut app,
    );

    assert!(effects.is_empty());
    assert_eq!(
        agent_toast(&app).as_deref(),
        Some("Trajectory debugger stopped (exit status: 1)")
    );
}

#[test]
fn doctor_planning_promotes_initial_session_binding() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().unbind_session_id();
    let target = doctor_target(&app, id);
    app.agents
        .get_mut(&id)
        .unwrap()
        .bind_session_id("bound".into());
    dispatch_task_result(
        TaskResult::DoctorFixPlanned {
            report_only: false,
            target,
            result: Ok(crate::app::actions::DoctorPlanningOutcome::Plan(Box::new(
                crate::diagnostics::test_fix_plan(temp.path()),
            ))),
        },
        &mut app,
    );
    let Some(crate::views::question_view::LocalQuestionKind::DoctorFix { target, .. }) = app.agents
        [&id]
        .question_view
        .as_ref()
        .and_then(|question| question.local_kind.as_ref())
    else {
        panic!("planning must open the doctor modal");
    };
    assert_eq!(
        target.session_id.as_ref().map(|id| id.0.as_ref()),
        Some("bound")
    );
}

#[test]
fn doctor_planning_rejects_bind_replace_and_unbind_rebind() {
    let temp = tempfile::tempdir().unwrap();
    for replacement in ["bind-replace", "unbind-rebind"] {
        let mut app = test_app_with_agent();
        let id = AgentId(0);
        app.agents.get_mut(&id).unwrap().unbind_session_id();
        let target = doctor_target(&app, id);
        let agent = app.agents.get_mut(&id).unwrap();
        agent.bind_session_id("first".into());
        if replacement == "bind-replace" {
            agent.bind_session_id("second".into());
        } else {
            agent.unbind_session_id();
            agent.bind_session_id("first".into());
        }
        dispatch_task_result(
            TaskResult::DoctorFixPlanned {
                report_only: false,
                target,
                result: Ok(crate::app::actions::DoctorPlanningOutcome::Plan(Box::new(
                    crate::diagnostics::test_fix_plan(temp.path()),
                ))),
            },
            &mut app,
        );
        assert!(app.agents[&id].question_view.is_none(), "{replacement}");
        assert!(
            last_system_text(&app, id).contains("session changed"),
            "{replacement}"
        );
    }
}

#[test]
fn doctor_planning_opens_refuses_remote_and_rejects_stale_identity() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let target = doctor_target(&app, id);

    app.agents.get_mut(&id).unwrap().prompt.set_text("draft");
    let scrollback_len = app.agents[&id].scrollback.len();
    dispatch_task_result(
        TaskResult::DoctorFixPlanned {
            report_only: false,
            target: target.clone(),
            result: Ok(crate::app::actions::DoctorPlanningOutcome::Plan(Box::new(
                crate::diagnostics::test_fix_plan(temp.path()),
            ))),
        },
        &mut app,
    );
    assert_eq!(app.agents[&id].prompt.text(), "");
    assert_eq!(
        app.agents[&id].scrollback.len(),
        scrollback_len,
        "the confirmation preview belongs only in the question modal"
    );
    let question = app.agents[&id]
        .question_view
        .as_ref()
        .expect("doctor question")
        .questions
        .first()
        .expect("doctor question contents");
    assert!(
        question.options[0]
            .preview
            .as_deref()
            .is_some_and(|preview| preview.contains("Doctor Fix")),
        "the modal must retain the exact fix preview"
    );
    app.agents.get_mut(&id).unwrap().take_question_view();

    dispatch_task_result(
        TaskResult::DoctorFixPlanned {
            report_only: false,
            target: target.clone(),
            result: Ok(crate::app::actions::DoctorPlanningOutcome::RunLocally(
                "grow doctor fix ssh-wrap".to_owned(),
            )),
        },
        &mut app,
    );
    assert!(
        last_system_text(&app, id)
            .contains("On your local computer, run: grow doctor fix ssh-wrap")
    );

    app.agents
        .get_mut(&id)
        .unwrap()
        .bind_session_id("replacement".into());
    dispatch_task_result(
        TaskResult::DoctorFixPlanned {
            report_only: false,
            target: target.clone(),
            result: Ok(crate::app::actions::DoctorPlanningOutcome::Plan(Box::new(
                crate::diagnostics::test_fix_plan(temp.path()),
            ))),
        },
        &mut app,
    );
    assert!(app.agents[&id].question_view.is_none());
    assert!(last_system_text(&app, id).contains("session changed"));
}

#[test]
fn doctor_apply_completion_prefers_initiator_then_active_and_welcome_fallback() {
    let mut app = three_agent_app();
    let initiator = AgentId(0);
    let active = AgentId(1);
    app.active_view = ActiveView::Agent(active);
    let target = doctor_target(&app, initiator);

    dispatch_task_result(
        TaskResult::DoctorFixApplied {
            target: target.clone(),
            result: Err("stale plan".to_owned()),
        },
        &mut app,
    );
    assert_eq!(
        last_system_text(&app, initiator),
        "Could not apply the fix: stale plan"
    );

    app.agents.shift_remove(&initiator);
    dispatch_task_result(
        TaskResult::DoctorFixApplied {
            target: target.clone(),
            result: Err("apply failed".to_owned()),
        },
        &mut app,
    );
    assert_eq!(
        last_system_text(&app, active),
        "Could not apply the fix: apply failed"
    );

    app.agents.clear();
    app.active_view = ActiveView::Welcome;
    dispatch_task_result(
        TaskResult::DoctorFixApplied {
            target,
            result: Err("validator failed".to_owned()),
        },
        &mut app,
    );
    assert_eq!(
        app.startup_warnings.last().unwrap().message,
        "Could not apply the fix: validator failed"
    );
}

#[test]
fn doctor_apply_progress_is_live_only_and_terminal_result_is_typed() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let target = doctor_target(&app, id);
    let temp = tempfile::tempdir().unwrap();
    let scrollback_len = app.agents[&id].scrollback.len();

    let effects = dispatch(
        Action::DoctorFixConfirmed {
            target: target.clone(),
            plan: Box::new(crate::diagnostics::test_fix_plan(temp.path())),
        },
        &mut app,
    );

    assert!(matches!(
        effects.as_slice(),
        [Effect::ApplyDoctorFix { .. }]
    ));
    assert_eq!(
        app.agents[&id].scrollback.len(),
        scrollback_len,
        "transient applying state must not enter immutable history"
    );
    assert!(
        app.agents[&id]
            .session
            .live_status(120)
            .is_some_and(|status| status.starts_with("Applying "))
    );

    dispatch_task_result(
        TaskResult::DoctorFixApplied {
            target,
            result: Err("write failed".to_owned()),
        },
        &mut app,
    );

    assert_eq!(app.agents[&id].session.live_status(120), None);
    let terminal = app.agents[&id]
        .scrollback
        .iter_entries()
        .last()
        .expect("terminal doctor Notice")
        .1;
    assert!(matches!(
        &terminal.block,
        RenderBlock::Notice(notice)
            if notice.category == crate::scrollback::blocks::NoticeCategory::Command
                && notice.tone == crate::scrollback::blocks::NoticeTone::Error
                && notice.text == "Could not apply the fix: write failed"
    ));
}

#[test]
fn doctor_apply_reload_success_does_not_claim_live_finding_disappeared() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let target = doctor_target(&app, id);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(".tmux.conf");
    dispatch_task_result(
        TaskResult::DoctorFixApplied {
            target,
            result: Ok(crate::diagnostics::FixOutcome::new_for_test(
                crate::diagnostics::TMUX_CLIPBOARD_ID,
                crate::diagnostics::FixStatus::Applied,
                path.clone(),
                None,
                crate::diagnostics::FixActivation::RequiresReload,
                None,
            )),
        },
        &mut app,
    );
    let output = last_system_text(&app, id);
    assert!(
        output.starts_with(&format!(
            "Added `set -g set-clipboard on` to `{}`.",
            path.display()
        )),
        "{output}"
    );
    assert!(
        output.contains("Reload tmux with `tmux source-file"),
        "{output}"
    );
    assert!(output.contains("Run /doctor again to verify"), "{output}");
    assert!(!output.contains("0 issues"), "{output}");
    assert!(!output.contains("Environment\n"), "{output}");
}

#[test]
fn doctor_apply_success_only_renders_resolution_instructions() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let target = doctor_target(&app, id);
    let temp = tempfile::tempdir().unwrap();
    dispatch_task_result(
        TaskResult::DoctorFixApplied {
            target,
            result: Ok(crate::diagnostics::FixOutcome::new_for_test(
                crate::diagnostics::SSH_WRAP_ID,
                crate::diagnostics::FixStatus::Applied,
                temp.path().join(".bashrc"),
                None,
                crate::diagnostics::FixActivation::SatisfiedNow,
                Some(crate::diagnostics::ShellKind::Bash),
            )),
        },
        &mut app,
    );
    let output = last_system_text(&app, id);
    assert!(output.starts_with("Set up SSH wrapping in"), "{output}");
    assert!(output.contains("Start a new shell"), "{output}");
    assert!(!output.contains("Environment\n"), "{output}");
    assert!(!output.contains("Findings\n"), "{output}");
}

#[test]
fn x11_primary_hint_requires_canonical_full_miss_outcome() {
    use crate::app::actions::{ClipboardPasteCompletion, ClipboardPasteTarget};
    assert_eq!(
        X11_PRIMARY_PASTE_HINT,
        "Try Shift+Insert to paste selected text"
    );
    let target = ClipboardPasteTarget::AgentPrompt {
        agent_id: AgentId(0),
        images_dir: None,
    };

    for completion in [
        ClipboardPasteCompletion::Handled,
        ClipboardPasteCompletion::Dropped,
        ClipboardPasteCompletion::Failed(
            crate::app::actions::ClipboardPasteFailure::AttachmentRead,
        ),
    ] {
        let mut app = test_app_with_agent();
        maybe_show_x11_primary_paste_hint(true, completion, &target, &mut app);
        assert!(
            app.agents[&AgentId(0)].toast.is_none(),
            "{completion:?} must not show full-miss guidance"
        );
    }

    let mut app = test_app_with_agent();
    maybe_show_x11_primary_paste_hint(false, ClipboardPasteCompletion::FullMiss, &target, &mut app);
    assert!(
        app.agents[&AgentId(0)].toast.is_none(),
        "non-X11 FullMiss must not show X11 guidance"
    );
}

#[test]
fn wrap_host_image_request_eligible_covers_full_miss_and_attachment_error_only() {
    use crate::app::actions::{ClipboardPasteCompletion, ClipboardPasteFailure};

    // A clean empty miss and a remote read *error* both fall through to the wrap
    // host-image request — the headless-SSH `grow wrap` image-paste fix.
    assert!(wrap_host_image_request_eligible(
        ClipboardPasteCompletion::FullMiss
    ));
    assert!(wrap_host_image_request_eligible(
        ClipboardPasteCompletion::Failed(ClipboardPasteFailure::AttachmentRead)
    ));

    // Every other outcome is a real dead end: it must keep toasting and never
    // solicit the host image.
    for completion in [
        ClipboardPasteCompletion::Handled,
        ClipboardPasteCompletion::Dropped,
        ClipboardPasteCompletion::Failed(ClipboardPasteFailure::TextRead),
        ClipboardPasteCompletion::Failed(ClipboardPasteFailure::TargetInsertion),
        ClipboardPasteCompletion::Failed(ClipboardPasteFailure::AlreadyReported),
    ] {
        assert!(
            !wrap_host_image_request_eligible(completion),
            "{completion:?} must not route to the wrap host-image request"
        );
    }
}

#[test]
fn x11_primary_hint_routes_to_originating_agent() {
    let mut app = test_app_with_agent();
    let origin = AgentId(0);
    let active = AgentId(1);
    let session = make_test_agent_session(&app, active, "active-session");
    app.agents
        .insert(active, AgentView::new(session, ScrollbackState::new()));
    app.active_view = ActiveView::Agent(active);
    let target = crate::app::actions::ClipboardPasteTarget::AgentPrompt {
        agent_id: origin,
        images_dir: None,
    };

    maybe_show_x11_primary_paste_hint(
        true,
        crate::app::actions::ClipboardPasteCompletion::FullMiss,
        &target,
        &mut app,
    );

    assert_eq!(
        app.agents[&origin]
            .toast
            .as_ref()
            .map(|(msg, _)| msg.as_str()),
        Some(X11_PRIMARY_PASTE_HINT),
    );
    assert!(
        app.agents[&active].toast.is_none(),
        "an unrelated active agent must not receive X11 paste guidance"
    );
}

#[test]
fn x11_primary_hint_routes_to_originating_dashboard() {
    let mut app = test_app_with_agent();
    open_dashboard(&mut app);
    app.active_view = ActiveView::Agent(AgentId(0));

    maybe_show_x11_primary_paste_hint(
        true,
        crate::app::actions::ClipboardPasteCompletion::FullMiss,
        &crate::app::actions::ClipboardPasteTarget::DashboardDispatch,
        &mut app,
    );

    assert_eq!(
        app.dashboard
            .as_ref()
            .and_then(|dashboard| dashboard.feedback.as_deref()),
        Some(X11_PRIMARY_PASTE_HINT),
    );
    assert!(
        app.agents[&AgentId(0)].toast.is_none(),
        "an unrelated active agent must not receive dashboard guidance"
    );
}

#[test]
fn clipboard_failure_routes_to_originating_agent_without_duplicate() {
    let mut app = test_app_with_agent();
    let origin = AgentId(0);
    let active = AgentId(1);
    let session = make_test_agent_session(&app, active, "active-session");
    app.agents
        .insert(active, AgentView::new(session, ScrollbackState::new()));
    app.active_view = ActiveView::Agent(active);
    let target = crate::app::actions::ClipboardPasteTarget::AgentPrompt {
        agent_id: origin,
        images_dir: None,
    };

    show_clipboard_failure(
        &target,
        crate::app::actions::ClipboardPasteFailure::TextRead,
        &mut app,
    );
    assert_eq!(
        app.agents[&origin]
            .toast
            .as_ref()
            .map(|(text, _)| text.as_str()),
        Some("Couldn't read clipboard text")
    );
    assert!(app.agents[&active].toast.is_none());

    app.agents[&origin].toast = Some((
        crate::scrollback::blocks::UiFeedback::new(
            crate::scrollback::blocks::NoticeTone::Error,
            "Couldn't save pasted image",
        ),
        std::time::Instant::now() + std::time::Duration::from_secs(3),
    ));
    show_clipboard_failure(
        &target,
        crate::app::actions::ClipboardPasteFailure::AlreadyReported,
        &mut app,
    );
    assert_eq!(
        app.agents[&origin]
            .toast
            .as_ref()
            .map(|(text, _)| text.as_str()),
        Some("Couldn't save pasted image")
    );
}

#[test]
fn clipboard_failure_routes_to_originating_dashboard() {
    let mut app = test_app_with_agent();
    open_dashboard(&mut app);
    app.active_view = ActiveView::Agent(AgentId(0));

    show_clipboard_failure(
        &crate::app::actions::ClipboardPasteTarget::DashboardDispatch,
        crate::app::actions::ClipboardPasteFailure::AttachmentRead,
        &mut app,
    );

    assert_eq!(
        app.dashboard
            .as_ref()
            .and_then(|dashboard| dashboard.feedback.as_deref()),
        Some("Couldn't read clipboard contents")
    );
    assert!(app.agents[&AgentId(0)].toast.is_none());
}

/// Regression (Bugbot): a failed `grow/subagent/cancel` RPC must NOT
/// finalize the row — the subagent may still be running. Only a shell
/// response of "nothing live" finalizes it.
#[test]
fn kill_rpc_failure_does_not_finalize_but_nothing_live_does() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = event_model::SessionId::new("test-session".to_owned());
    {
        let agent = app.agents.get_mut(&id).unwrap();
        let mut info = make_test_subagent("child-1", "sa-1");
        info.pending_kill = true;
        agent
            .session
            .subagent_sessions
            .insert("child-1".into(), info);
    }

    // RPC failed → leave the row (the subagent may still be running).
    dispatch_task_result(
        TaskResult::KillSubagentComplete {
            session_id: sid.clone(),
            subagent_id: "sa-1".into(),
            outcome: SubagentKillOutcome::RpcFailed,
        },
        &mut app,
    );
    assert!(
        !app.agents[&id].session.subagent_sessions["child-1"].finished,
        "a failed cancel RPC must not finalize the row"
    );

    // Nothing live → no finish coming, so the pager finalizes the row.
    dispatch_task_result(
        TaskResult::KillSubagentComplete {
            session_id: sid,
            subagent_id: "sa-1".into(),
            outcome: SubagentKillOutcome::NothingLive { status: None },
        },
        &mut app,
    );
    assert!(
        app.agents[&id].session.subagent_sessions["child-1"].finished,
        "nothing-live must finalize the orphan row"
    );
}

/// An already-finished orphan's real terminal status (`NothingLive { status:
/// Some(..) }`) is forwarded to the finalized row, not flattened to "cancelled".
#[test]
fn kill_nothing_live_with_status_stamps_real_terminal_status() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = event_model::SessionId::new("test-session".to_owned());
    {
        let agent = app.agents.get_mut(&id).unwrap();
        let mut info = make_test_subagent("child-1", "sa-1");
        info.pending_kill = true;
        agent
            .session
            .subagent_sessions
            .insert("child-1".into(), info);
    }

    dispatch_task_result(
        TaskResult::KillSubagentComplete {
            session_id: sid,
            subagent_id: "sa-1".into(),
            outcome: SubagentKillOutcome::NothingLive {
                status: Some("completed".into()),
            },
        },
        &mut app,
    );
    let info = &app.agents[&id].session.subagent_sessions["child-1"];
    assert!(info.finished, "already-finished orphan must be finalized");
    assert_eq!(
        info.status.as_deref(),
        Some("completed"),
        "the shell's real terminal status must be stamped, not 'cancelled'"
    );
}

/// W4: a `Running` status response adopts the turn (turn-start shim) only
/// while the prompt is still `TurnSubmitting` — the queue/changed path
/// gates its own shim with the same `is_turn_submitting()` guard. From
/// `TurnSubmitting` the shim renders the prompt block and enters
/// `TurnRunning`.
#[test]
fn running_status_shims_only_while_submitting() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnSubmitting;
        agent.session.current_prompt_id = Some("pid-run".into());
        agent.session.begin_prompt_status_query("pid-run");
        agent.apply_follow_ups("resp-1".into(), "pid-run", vec!["follow up".into()]);
    }

    let effects = dispatch(
        Action::TaskComplete(TaskResult::PromptStatusResolved {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            binding_epoch: 0,
            query_generation: 1,
            prompt_id: Some("pid-run".into()),
            response_session_id: Some("test-session".into()),
            response_control_epoch: Some("test-epoch".into()),
            observation_source: Some("runtime".into()),
            status: Ok(crate::app::actions::PromptStatusWire::Running {
                turn_start_ms: chrono::Utc::now().timestamp_millis() as u64,
            }),
        }),
        &mut app,
    );

    assert!(effects.is_empty());
    let agent = &app.agents[&id];
    assert!(
        agent.session.state.is_turn_running(),
        "a Running response must adopt the turn from Submitting"
    );
    assert!(
        agent.follow_ups.is_none(),
        "the turn-start shim clears the previous response's follow-up chips"
    );
    assert!(agent.session.turn_start_ms.is_some());
    assert!(agent.session.turn_started_at.is_some());
    assert!(!agent.session.prompt_status_query_matches("pid-run"));
}

/// W4: once the turn is already `TurnRunning`, a further `Running` status
/// response (the C1 watchdog's bounded re-poll, or a duplicate
/// queue/changed + status delivery) must only refresh the anchors — never
/// re-run the shim. Re-running it would start a second turn boundary and
/// drop the current turn's follow-up chips.
#[test]
fn running_status_skips_shim_when_turn_already_running() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("pid-run".into());
        agent.session.begin_prompt_status_query("pid-run");
        agent.apply_follow_ups("resp-1".into(), "pid-run", vec!["follow up".into()]);
    }

    let effects = dispatch(
        Action::TaskComplete(TaskResult::PromptStatusResolved {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            binding_epoch: 0,
            query_generation: 1,
            prompt_id: Some("pid-run".into()),
            response_session_id: Some("test-session".into()),
            response_control_epoch: Some("test-epoch".into()),
            observation_source: Some("runtime".into()),
            status: Ok(crate::app::actions::PromptStatusWire::Running {
                turn_start_ms: chrono::Utc::now().timestamp_millis() as u64,
            }),
        }),
        &mut app,
    );

    assert!(effects.is_empty());
    let agent = &app.agents[&id];
    assert!(agent.session.state.is_turn_running());
    assert!(
        agent.follow_ups.is_some(),
        "an already-Running turn must not re-run the shim (it would drop the chips)"
    );
    assert!(agent.session.turn_start_ms.is_some());
    assert!(agent.session.turn_started_at.is_some());
    assert!(!agent.session.prompt_status_query_matches("pid-run"));
}

#[test]
fn prompt_status_observations_project_waiting_copy_without_finalizing() {
    use crate::stream::tracker::{TurnActivity, WaitingReason};
    use crate::app::actions::PromptStatusWire;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("pid-observe".into());
        agent
            .session
            .set_compaction_activity(Some(TurnActivity::Responding));
    }

    for (status, expected) in [
        (PromptStatusWire::Unknown, WaitingReason::ObservationUnknown),
        (PromptStatusWire::Settling, WaitingReason::Settling),
    ] {
        let generation = app.agents[&id]
            .session
            .begin_prompt_status_query("pid-observe");
        let _ = dispatch(
            Action::TaskComplete(TaskResult::PromptStatusResolved {
                agent_id: id,
                session_id: event_model::SessionId::new("test-session"),
                binding_epoch: 0,
                query_generation: generation,
                prompt_id: Some("pid-observe".into()),
                response_session_id: Some("test-session".into()),
                response_control_epoch: Some("test-epoch".into()),
                observation_source: Some("runtime".into()),
                status: Ok(status),
            }),
            &mut app,
        );

        let agent = &app.agents[&id];
        assert!(matches!(agent.session.state, AgentState::TurnRunning));
        assert_eq!(
            agent.session.prompt_status_waiting_reason,
            Some(expected.clone())
        );
        assert_eq!(
            agent.resolve_turn_activity(),
            Some(TurnActivity::Waiting(expected))
        );
        assert_eq!(
            agent.session.turn_activity(),
            Some(TurnActivity::Responding),
            "status observation must not overwrite tracker facts"
        );
    }

    // Session lifecycle terminal evidence has no prompt identity, so it may
    // describe delivery as pending but must not finalize the foreground turn.
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.current_prompt_id = None;
    }
    let generation = app.agents[&id].session.begin_lifecycle_status_query();
    let _ = dispatch(
        Action::TaskComplete(TaskResult::PromptStatusResolved {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            binding_epoch: 0,
            query_generation: generation,
            prompt_id: None,
            response_session_id: Some("test-session".into()),
            response_control_epoch: Some("test-epoch".into()),
            observation_source: Some("runtime".into()),
            status: Ok(PromptStatusWire::Terminal {
                stop_reason: "completed".into(),
                agent_result: None,
            }),
        }),
        &mut app,
    );
    let agent = &app.agents[&id];
    assert!(matches!(agent.session.state, AgentState::TurnRunning));
    assert_eq!(
        agent.session.prompt_status_waiting_reason,
        Some(WaitingReason::DeliveryPending)
    );
    assert_eq!(
        agent.resolve_turn_activity(),
        Some(TurnActivity::Waiting(WaitingReason::DeliveryPending))
    );
}

#[test]
fn confirmed_running_or_queued_prompt_clears_observation_copy() {
    use crate::stream::tracker::WaitingReason;
    use crate::app::actions::PromptStatusWire;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    for status in [
        PromptStatusWire::Running {
            turn_start_ms: chrono::Utc::now().timestamp_millis() as u64,
        },
        PromptStatusWire::Queued {
            position: 1,
            queue_version: 1,
        },
    ] {
        {
            let agent = app.agents.get_mut(&id).unwrap();
            agent.session.state = AgentState::TurnRunning;
            agent.session.current_prompt_id = Some("pid-confirmed".into());
            agent.session.prompt_status_waiting_reason = Some(WaitingReason::ObservationUnknown);
        }
        let generation = app.agents[&id]
            .session
            .begin_prompt_status_query("pid-confirmed");
        let _ = dispatch(
            Action::TaskComplete(TaskResult::PromptStatusResolved {
                agent_id: id,
                session_id: event_model::SessionId::new("test-session"),
                binding_epoch: 0,
                query_generation: generation,
                prompt_id: Some("pid-confirmed".into()),
                response_session_id: Some("test-session".into()),
                response_control_epoch: Some("test-epoch".into()),
                observation_source: Some("runtime".into()),
                status: Ok(status),
            }),
            &mut app,
        );
        assert_eq!(app.agents[&id].session.prompt_status_waiting_reason, None);
        assert!(matches!(
            app.agents[&id].session.state,
            AgentState::TurnRunning
        ));
    }
}

#[test]
fn cancel_complete_does_nothing() {
    let mut app = test_app_with_agent();
    let effects = dispatch(Action::TaskComplete(TaskResult::CancelComplete), &mut app);
    assert!(effects.is_empty());
}

#[test]
fn stale_switch_agent_completion_is_ignored() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let control_token = app
        .agents
        .get_mut(&id)
        .unwrap()
        .session
        .begin_agent_switch("reviewer");
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .invalidate_controls();
    let before = app.agents[&id].scrollback.len();
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SwitchAgentComplete {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            control_token,
            agent_name: "reviewer".into(),
            result: control_rpc_accepted(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert_ne!(app.agents[&id].session.agent_name(), Some("reviewer"));
    assert_eq!(
        app.agents[&id].scrollback.len(),
        before,
        "remote-only complete must not push local switch feedback"
    );
}

#[test]
fn switch_agent_complete_failure_writes_scrollback() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let control_token = app
        .agents
        .get_mut(&id)
        .unwrap()
        .session
        .begin_agent_switch("missing");
    let before = app.agents[&id].scrollback.len();
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SwitchAgentComplete {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            control_token,
            agent_name: "missing".into(),
            result: Err(local_control_failure("unknown agent: missing")),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert_eq!(app.agents[&id].scrollback.len(), before + 1);
    let scrollback = &app.agents[&id].scrollback;
    let last = scrollback.entry(scrollback.len() - 1).expect("last entry");
    let text = match &last.block {
        crate::scrollback::block::RenderBlock::Notice(b) => b.text.clone(),
        other => panic!("expected System block, got {other:?}"),
    };
    assert!(
        text.contains("Agent switch to missing failed"),
        "expected failure scrollback, got {text}"
    );
}

#[test]
fn shell_owned_control_failure_does_not_duplicate_a_local_notice() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let control_token = app
        .agents
        .get_mut(&id)
        .unwrap()
        .session
        .begin_agent_switch("missing");
    let before = app.agents[&id].scrollback.len();
    dispatch(
        Action::TaskComplete(TaskResult::SwitchAgentComplete {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            control_token,
            agent_name: "missing".into(),
            result: Err(ControlRequestFailure {
                message: "unknown Agent".into(),
                session_missing: false,
                terminal_published: true,
            }),
        }),
        &mut app,
    );
    assert_eq!(
        app.agents[&id].scrollback.len(),
        before,
        "the durable Shell Rejected event is the sole terminal owner"
    );
}

#[test]
fn switch_model_complete_failure_pushes_error_and_clears_pending() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let model_id = grow_runtime::types::ModelId::new(std::sync::Arc::from("bad-model"));

    let control_token = app
        .agents
        .get_mut(&id)
        .unwrap()
        .session
        .begin_model_switch_for_test();
    let old_current = app.agents[&id].session.models.current.clone();
    let initial_scrollback = app.agents[&id].scrollback.len();

    let effects = dispatch(
        Action::TaskComplete(TaskResult::SwitchModelComplete {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            control_token,
            model_id: model_id.clone(),
            effort: None,
            result: Err(local_control_failure("model not found")),
        }),
        &mut app,
    );

    assert!(effects.is_empty());
    // Pending flag cleared.
    assert!(!app.agents[&id].session.model_switch_pending());
    // Current model unchanged.
    assert_eq!(app.agents[&id].session.models.current, old_current);
    // Error message pushed to scrollback.
    assert_eq!(app.agents[&id].scrollback.len(), initial_scrollback + 1);
}

#[test]
fn failed_model_switch_preserves_local_selection() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    let prev_model = grow_runtime::types::ModelId::new(std::sync::Arc::from("original-model"));
    let new_model = grow_runtime::types::ModelId::new(std::sync::Arc::from("cursor-model"));

    // Set up catalog with both models.
    let agent = app.agents.get_mut(&id).unwrap();
    agent.session.models.available.insert(
        prev_model.clone(),
        grow_runtime::types::ModelInfo::new(prev_model.clone(), "Original".to_string()),
    );
    agent.session.models.available.insert(
        new_model.clone(),
        grow_runtime::types::ModelInfo::new(new_model.clone(), "Cursor".to_string()),
    );
    // Local control correlation does not own a speculative selection. A failure
    // must therefore not overwrite the current local projection.
    agent.session.models.set_current(new_model.clone(), None);
    let control_token = agent.session.begin_model_switch_for_test();

    assert_eq!(agent.session.models.current, Some(new_model.clone()));

    dispatch(
        Action::TaskComplete(TaskResult::SwitchModelComplete {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            control_token,
            model_id: new_model.clone(),
            effort: None,
            result: Err(local_control_failure("request failed")),
        }),
        &mut app,
    );

    // models.current remains the value that was already projected locally.
    assert_eq!(
        app.agents[&id].session.models.current,
        Some(new_model),
        "models.current must not be rolled back when a switch fails",
    );
}

#[test]
fn reconnect_terminal_superseded_drains_local_sampling_desired() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let target = grow_runtime::types::ModelId::new("provider/reconnect-target");
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .models
        .available
        .insert(
            target.clone(),
            grow_runtime::types::ModelInfo::new(target.clone(), "Reconnect Target"),
        );
    let effects = dispatch(
        Action::SwitchModel {
            model_id: target.clone(),
            effort: None,
        },
        &mut app,
    );
    let original = match effects.as_slice() {
        [Effect::SwitchModel { control_token, .. }] => *control_token,
        other => panic!("expected model control, got {other:?}"),
    };

    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .rearm_controls_for_reconnect();
    let retry = app.agents[&id].session.current_control_token_for_test();
    assert_eq!(retry.client_id, original.client_id);
    assert_eq!(retry.generation, original.generation);
    assert_eq!(retry.sequence, original.sequence);
    assert_ne!(retry.dispatch_generation, original.dispatch_generation);

    dispatch(
        Action::TaskComplete(TaskResult::SwitchModelComplete {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            control_token: retry,
            model_id: target.clone(),
            effort: None,
            result: Ok(ControlRpcOutcome::Superseded),
        }),
        &mut app,
    );

    assert!(!app.agents[&id].session.sampling_control_pending());
    assert_ne!(
        app.agents[&id].session.models_for_control_intent().current,
        Some(target),
        "a terminal Superseded response must drain the reconnect retry"
    );
}

#[test]
fn reconnect_generation_discards_old_control_completion() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let old_model = grow_runtime::types::ModelId::new("old-completion-model");
    let new_model = grow_runtime::types::ModelId::new("post-reconnect-model");
    for model in [&old_model, &new_model] {
        app.agents
            .get_mut(&id)
            .unwrap()
            .session
            .models
            .available
            .insert(
                model.clone(),
                grow_runtime::types::ModelInfo::new(model.clone(), model.0.to_string()),
            );
    }
    let old_effects = dispatch(
        Action::SwitchModel {
            model_id: old_model.clone(),
            effort: None,
        },
        &mut app,
    );
    let old_token = match old_effects.as_slice() {
        [Effect::SwitchModel { control_token, .. }] => *control_token,
        other => panic!("expected old model control, got {other:?}"),
    };
    app.agents.get_mut(&id).unwrap().begin_session_reload(7);
    let new_effects = dispatch(
        Action::SwitchModel {
            model_id: new_model.clone(),
            effort: None,
        },
        &mut app,
    );
    let new_token = match new_effects.as_slice() {
        [
            Effect::SwitchModel {
                control_token,
                model_id,
                ..
            },
        ] if model_id == &new_model => *control_token,
        other => panic!("latest target must replace and dispatch immediately, got {other:?}"),
    };

    let stale_effects = dispatch(
        Action::TaskComplete(TaskResult::SwitchModelComplete {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            control_token: old_token,
            model_id: old_model.clone(),
            effort: None,
            result: control_rpc_accepted(),
        }),
        &mut app,
    );
    assert!(stale_effects.is_empty());
    assert_ne!(app.agents[&id].session.models.current, Some(old_model));
    assert!(app.agents[&id].session.controls_pending());
    assert_eq!(
        app.agents[&id].session.current_control_token_for_test(),
        new_token,
        "the old transport completion must not consume the replacement target"
    );
}

#[test]
fn no_deferred_switch_means_no_extra_effect() {
    // When there is no deferred model switch, SessionCreated should
    // not produce a SwitchModel effect.
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    // Remove session_id to simulate pre-session state.
    app.agents.get_mut(&id).unwrap().session.session_id = None;
    assert!(app.agents[&id].session.deferred_model_switch.is_none());

    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: "new-session".into(),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );

    // No SwitchModel effect.
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::SwitchModel { .. }))
    );
    assert!(!app.agents[&id].session.model_switch_pending());
}

#[test]
fn bundle_status_ready_populates_state() {
    let mut app = test_app();

    dispatch(
        Action::TaskComplete(TaskResult::BundleStatusReady {
            has_cache: true,
            version: Some("v2".into()),
            agents: vec!["default".into()],
            skills: vec!["commit".into(), "code-review".into()],
        }),
        &mut app,
    );

    assert!(app.bundle_state.has_cache);
    assert_eq!(app.bundle_state.version, "v2");
    assert_eq!(app.bundle_state.agents, vec!["default"]);
    assert_eq!(app.bundle_state.skills, vec!["commit", "code-review"]);
}

#[test]
fn bundle_status_failed_logs_but_keeps_state() {
    let mut app = test_app();
    app.bundle_state.has_cache = true;
    app.bundle_state.version = "keep-me".into();

    dispatch(
        Action::TaskComplete(TaskResult::BundleStatusFailed {
            error: "status fetch failed".into(),
        }),
        &mut app,
    );

    assert!(app.bundle_state.has_cache);
    assert_eq!(app.bundle_state.version, "keep-me");
}

#[test]
fn catalog_entry_ready_opens_viewer() {
    let mut app = test_app_with_agent();

    dispatch(
        Action::TaskComplete(TaskResult::CatalogEntryReady {
            kind: "agent".into(),
            name: "review".into(),
            content: "# Review".into(),
        }),
        &mut app,
    );

    let ActiveView::Agent(id) = app.active_view else {
        panic!("expected agent view");
    };
    let agent = app.agents.get(&id).unwrap();
    assert!(agent.block_viewer.is_some());
    let viewer = agent.block_viewer.as_ref().unwrap();
    assert_eq!(
        viewer.kind,
        crate::views::block_viewer::ViewerKind::PlainText
    );
}

#[test]
fn catalog_entry_failed_shows_system_message() {
    let mut app = test_app_with_agent();
    let initial_len = {
        let ActiveView::Agent(id) = app.active_view else {
            panic!("expected agent view");
        };
        app.agents[&id].scrollback.len()
    };

    let effects = dispatch(
        Action::TaskComplete(TaskResult::CatalogEntryFailed {
            error: "not found".into(),
        }),
        &mut app,
    );

    assert!(effects.is_empty());
    let ActiveView::Agent(id) = app.active_view else {
        panic!("expected agent view");
    };
    let agent = app.agents.get(&id).unwrap();
    assert!(agent.block_viewer.is_none());
    assert!(agent.scrollback.len() > initial_len);
}

#[test]
fn available_commands_refreshed_updates_generation() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let gen_before = app.agents[&id].session.available_commands_generation;

    let commands = vec![
        event_model::AvailableCommand::new("commit", "Create a commit").meta(
            serde_json::json!({"scope": "local", "path": "/skill/SKILL.md"})
                .as_object()
                .cloned(),
        ),
    ];
    let effects = dispatch(
        Action::TaskComplete(TaskResult::AvailableCommandsRefreshed {
            agent_id: id,
            commands,
            tools: None,
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert_eq!(
        app.agents[&id].session.available_commands_generation,
        gen_before + 1
    );
    assert_eq!(app.agents[&id].session.available_commands.len(), 1);
    assert_eq!(app.agents[&id].session.available_commands[0].name, "commit");
}

#[test]
fn available_commands_refreshed_empty_is_noop() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let gen_before = app.agents[&id].session.available_commands_generation;

    let effects = dispatch(
        Action::TaskComplete(TaskResult::AvailableCommandsRefreshed {
            agent_id: id,
            commands: vec![],
            tools: None,
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert_eq!(
        app.agents[&id].session.available_commands_generation,
        gen_before,
    );
}

// -- Session deletion from the /resume picker -----------------------

#[test]
fn delete_session_complete_clears_local_picker_entries_and_content_hits() {
    use crate::views::modal::ActiveModal;
    use crate::views::session_picker::{PickerItem, build_entry_map};

    let mut app = test_app_with_agent();
    open_session_picker_with(
        &mut app,
        vec![
            make_picker_entry("shared", "/r"),
            make_picker_entry("keep", "/r"),
        ],
    );
    let hit = grow_runtime::types::SearchSessionHit {
        session_id: "shared".into(),
        summary: "shared".into(),
        cwd: "/r".into(),
        updated_at: chrono::Utc::now().to_rfc3339(),
        snippet: Some("deleted content".into()),
        score: 1.0,
        matched_fields: vec![],
    };
    if let Some(ActiveModal::SessionPicker {
        state,
        content_results,
        ..
    }) = get_active_agent_mut(&mut app)
        .unwrap()
        .active_modal
        .as_mut()
    {
        state.set_query("shared");
        *content_results = Some(vec![hit.clone()]);
    }
    app.session_picker_entries = Some(vec![
        make_picker_entry("shared", "/r"),
        make_picker_entry("keep", "/r"),
    ]);
    app.session_picker_state.set_query("shared");
    app.session_picker_content_results = Some(vec![hit]);

    let removed = AgentId(99);
    let session = make_test_agent_session(&app, removed, "shared");
    app.agents
        .insert(removed, AgentView::new(session, ScrollbackState::new()));
    let _ = dispatch_task_result(
        TaskResult::DeleteSessionComplete {
            bindings: session_delete_bindings(&app, &("shared")),
            session_id: "shared".into(),
            after: crate::app::actions::AfterSessionDelete::Stay,
        },
        &mut app,
    );

    assert!(
        !app.agents.contains_key(&removed),
        "Stay must retire the matching local view"
    );
    let agent = get_active_agent(&app).unwrap();
    let Some(ActiveModal::SessionPicker {
        entries: Some(modal_entries),
        content_results: Some(modal_hits),
        state: modal_state,
        ..
    }) = agent.active_modal.as_ref()
    else {
        panic!("expected modal picker");
    };
    assert_eq!(
        modal_entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        vec!["keep"]
    );
    assert!(modal_hits.is_empty());
    let modal_map = build_entry_map(
        Some(modal_entries),
        Some(modal_hits),
        "shared",
        true,
        false,
        None,
    );
    assert!(
        !modal_map
            .iter()
            .any(|item| matches!(item, Some(PickerItem::Content { .. })))
    );
    assert_eq!(modal_state.query(), "shared");

    let welcome_entries = app.session_picker_entries.as_deref().unwrap();
    let welcome_hits = app.session_picker_content_results.as_deref().unwrap();
    assert_eq!(
        welcome_entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        vec!["keep"]
    );
    assert!(welcome_hits.is_empty());
    let welcome_map = build_entry_map(
        Some(welcome_entries),
        Some(welcome_hits),
        "shared",
        false,
        false,
        None,
    );
    assert!(
        !welcome_map
            .iter()
            .any(|item| matches!(item, Some(PickerItem::Content { .. })))
    );
}

#[test]
fn delete_session_failed_keeps_all_entries() {
    use crate::views::modal::ActiveModal;
    let mut app = test_app_with_agent();
    open_session_picker_with(
        &mut app,
        vec![make_picker_entry("s0", "/r"), make_picker_entry("s1", "/r")],
    );

    let _ = dispatch_task_result(
        TaskResult::DeleteSessionFailed {
            bindings: session_delete_bindings(&app, &("s1")),
            session_id: "s1".into(),
            error: "boom".into(),
            runtime_invalidated: None,
        },
        &mut app,
    );

    let agent = get_active_agent(&app).expect("active agent");
    let Some(ActiveModal::SessionPicker {
        entries: Some(list),
        ..
    }) = agent.active_modal.as_ref()
    else {
        panic!("expected SessionPicker modal");
    };
    assert_eq!(list.len(), 2, "a failed delete must not remove any entry");
}

#[test]
fn rename_session_failed_keeps_local_display_name_and_pushes_system_block() {
    // Pins the documented design decision: a failed on-disk rename
    // does NOT roll back the local `display_name` cache (the cache
    // is the source of truth for the modal's rendering and the
    // disk write is best-effort). The user sees the failure via
    // the system-block message instead.
    let mut app = test_app_with_agent();
    // Seed the cache as the rename path would have done.
    if let Some(a) = app.agents.get_mut(&AgentId(0)) {
        a.display_name = Some("optimistic title".into());
    }
    let scrollback_len_before = app.agents[&AgentId(0)].scrollback.len();

    let _effects = dispatch_task_result(
        TaskResult::RenameSessionFailed {
            agent_id: AgentId(0),
            error: "boom".into(),
        },
        &mut app,
    );

    // No rollback.
    assert_eq!(
        app.agents[&AgentId(0)].display_name.as_deref(),
        Some("optimistic title"),
        "display_name must NOT roll back on RenameSessionFailed"
    );
    // System block appended with the error.
    let scrollback = &app.agents[&AgentId(0)].scrollback;
    assert_eq!(
        scrollback.len(),
        scrollback_len_before + 1,
        "system block must be appended"
    );
    let last = scrollback.entry(scrollback.len() - 1).expect("last entry");
    let text = match &last.block {
        crate::scrollback::block::RenderBlock::Notice(b) => b.text.clone(),
        other => panic!("expected System block, got {other:?}"),
    };
    assert!(
        text.contains("Couldn't rename session: boom"),
        "system block must surface the error; got: {text:?}"
    );
}

/// `apply_setting_rollback` on a known key reverts the in-memory
/// cache without emitting any new effects.
#[test]
fn rollback_known_key_reverts_cache_and_no_effect() {
    use crate::settings::SettingValue;
    let mut app = test_app_with_agent();
    // Toggle to true first.
    let _ = dispatch(Action::SetCompactMode(true), &mut app);
    assert!(app.current_ui.compact_mode);
    // Now simulate persist failure that rolls back to false.
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SettingPersistFailed {
            key: "compact_mode",
            rollback_value: SettingValue::Bool(false),
            error: "test-error".into(),
        }),
        &mut app,
    );
    assert!(
        effects.is_empty(),
        "rollback path must NOT emit any new Effects (would loop)",
    );
    // Cache is reverted.
    assert!(!app.current_ui.compact_mode);
}

/// `apply_setting_rollback` on an unknown key surfaces a tracing
/// error and a secondary toast, but does not panic.
#[test]
fn rollback_unknown_key_does_not_panic() {
    use crate::settings::SettingValue;
    let mut app = test_app_with_agent();
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SettingPersistFailed {
            key: "nonexistent_setting",
            rollback_value: SettingValue::Bool(true),
            error: "test-error".into(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    // No assertion on cache state (no arm to rollback through);
    // the toast surfaces the inconsistency to the user.
}

#[test]
fn persist_failed_toast_contains_key_and_error() {
    use crate::settings::SettingValue;
    let mut app = test_app_with_agent();
    let _ = dispatch(
        Action::TaskComplete(TaskResult::SettingPersistFailed {
            key: "compact_mode",
            rollback_value: SettingValue::Bool(false),
            error: "permission denied".into(),
        }),
        &mut app,
    );
    let toast = read_toast(&app);
    assert!(toast.contains("compact_mode"));
    assert!(toast.contains("permission denied"));
    assert!(toast.contains('\u{2717}'));
}

/// Rollback path must revert BOTH `app.current_ui` AND the
/// thread-local cache — failing only on one is the bug class
/// the inner/outer split exists to prevent.
#[test]
fn rollback_reverts_thread_local_cache_too() {
    use crate::settings::SettingValue;
    std::thread::spawn(|| {
        let mut app = test_app_with_agent();
        // Optimistic set: cache → true.
        let _ = dispatch(Action::SetCompactMode(true), &mut app);
        assert!(crate::appearance::cache::load());

        // Synthesize failure: rollback to false.
        let _ = dispatch(
            Action::TaskComplete(TaskResult::SettingPersistFailed {
                key: "compact_mode",
                rollback_value: SettingValue::Bool(false),
                error: "test-error".into(),
            }),
            &mut app,
        );
        assert!(
            !app.current_ui.compact_mode,
            "rollback must update app.current_ui"
        );
        assert!(
            !crate::appearance::cache::load(),
            "rollback must also revert the cache — otherwise the renderer \
                 still shows the optimistic value while current_ui shows the rolled-back one"
        );
    })
    .join()
    .unwrap();
}

/// Notice fires once per relaxed run; survives search, re-arms on a cwd-scoped browse.
#[test]
fn session_list_relax_surfaces_notice_once() {
    let relax_response = |seq| {
        Action::TaskComplete(TaskResult::SessionListLoaded {
            scope: ListScope::Repo,
            sessions: vec![make_picker_entry("local-other-cwd-1", "/elsewhere")],
            seq,
            query: None,
        })
    };

    let mut app = test_app_with_agent();
    open_session_picker_with(&mut app, vec![]);
    let _ = dispatch(Action::FetchSessionList, &mut app);
    let seq = app.session_picker_list_seq;
    let _ = dispatch(relax_response(seq), &mut app);
    assert!(
        read_toast(&app).contains("this repo"),
        "the relaxed scope must be explained"
    );

    app.agents.get_mut(&AgentId(0)).unwrap().toast = None;
    let _ = dispatch(relax_response(seq), &mut app);
    assert!(
        app.agents[&AgentId(0)].toast.is_none(),
        "the relax notice must not repeat while the scope is unchanged"
    );

    let _ = dispatch(
        Action::TaskComplete(TaskResult::SessionListLoaded {
            scope: ListScope::Cwd,
            sessions: vec![],
            seq,
            query: Some("needle".into()),
        }),
        &mut app,
    );
    let _ = dispatch(relax_response(seq), &mut app);
    assert!(
        app.agents[&AgentId(0)].toast.is_none(),
        "a search response must not re-arm the relax notice"
    );

    let _ = dispatch(
        Action::TaskComplete(TaskResult::SessionListLoaded {
            scope: ListScope::Cwd,
            sessions: vec![make_picker_entry("local-here-1", "/here")],
            seq,
            query: None,
        }),
        &mut app,
    );
    let _ = dispatch(relax_response(seq), &mut app);
    assert!(
        read_toast(&app).contains("this repo"),
        "a scope change back to relaxed must notify again"
    );
}

/// Welcome view can't render toasts, so the one-shot notice must not latch there.
#[test]
fn session_list_relax_on_welcome_does_not_latch() {
    let mut app = test_app();
    assert!(matches!(app.active_view, ActiveView::Welcome));
    let _ = dispatch(
        Action::TaskComplete(TaskResult::SessionListLoaded {
            scope: ListScope::All,
            sessions: vec![make_picker_entry("local-other-cwd-1", "/elsewhere")],
            seq: 0,
            query: None,
        }),
        &mut app,
    );
    assert!(
        app.session_picker_relaxed_notified_for.is_none(),
        "a notice that cannot render must not latch"
    );
}

/// The notice is keyed by browse cwd: a different directory re-notifies even
/// though the prior latch is set.
#[test]
fn session_list_relax_renotifies_when_cwd_changes() {
    let relax = |seq| {
        Action::TaskComplete(TaskResult::SessionListLoaded {
            scope: ListScope::Repo,
            sessions: vec![make_picker_entry("local-other-cwd-1", "/elsewhere")],
            seq,
            query: None,
        })
    };

    let mut app = test_app_with_agent();
    open_session_picker_with(&mut app, vec![]);

    app.agents.get_mut(&AgentId(0)).unwrap().session.cwd = "/repo/a".into();
    let _ = dispatch(Action::FetchSessionList, &mut app);
    let _ = dispatch(relax(app.session_picker_list_seq), &mut app);
    assert!(
        read_toast(&app).contains("this repo"),
        "the first cwd must notify"
    );

    app.agents.get_mut(&AgentId(0)).unwrap().toast = None;
    app.agents.get_mut(&AgentId(0)).unwrap().session.cwd = "/repo/b".into();
    let _ = dispatch(Action::FetchSessionList, &mut app);
    let _ = dispatch(relax(app.session_picker_list_seq), &mut app);
    assert!(
        read_toast(&app).contains("this repo"),
        "a different cwd must re-notify even with the prior latch set"
    );
}

/// Canary: an empty list without a degraded lane keeps the generic toast.
#[test]
fn session_list_empty_without_partial_keeps_generic_toast() {
    let mut app = test_app_with_agent();
    open_session_picker_with(&mut app, vec![]);
    let _ = dispatch(Action::FetchSessionList, &mut app);
    let _ = dispatch(
        Action::TaskComplete(TaskResult::SessionListLoaded {
            scope: ListScope::Cwd,
            sessions: vec![],
            seq: app.session_picker_list_seq,
            query: None,
        }),
        &mut app,
    );
    assert!(read_toast(&app).contains("No sessions found"));
}

#[test]
fn doctor_dispatch_defers_collection_and_limits_duplicate_requests() {
    use crate::slash::command::DoctorRequest;
    let mut app = test_app_with_agent();
    let cwd = app.agents[&AgentId(0)].session.cwd.clone();
    for request in [
        DoctorRequest::Report,
        DoctorRequest::ListFixes,
        DoctorRequest::Fix(crate::diagnostics::TMUX_CLIPBOARD_ID, None),
    ] {
        let effects = super::super::prompt::dispatch_doctor(request, &mut app);
        assert!(
            matches!(effects.as_slice(), [Effect::PrepareDoctor { input, .. }] if input.workspace == cwd)
        );
        assert!(super::super::prompt::dispatch_doctor(DoctorRequest::Report, &mut app).is_empty());
        assert_eq!(app.doctor_collection.available_permits(), 0);
        drop(effects);
        assert_eq!(app.doctor_collection.available_permits(), 1);
    }
}

#[test]
fn doctor_report_completion_stays_with_original_session() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let target = doctor_target(&app, id);
    app.active_view = crate::app::root::ActiveView::Welcome;
    dispatch_task_result(
        TaskResult::DoctorFixPlanned {
            report_only: true,
            target: target.clone(),
            result: Ok(crate::app::actions::DoctorPlanningOutcome::Report(
                "original report".into(),
            )),
        },
        &mut app,
    );
    assert!(matches!(&app.agents[&id].scrollback.last().unwrap().block,
        RenderBlock::Notice(block) if block.text == "original report"));
    let count = app.agents[&id].scrollback.len();
    app.agents
        .get_mut(&id)
        .unwrap()
        .bind_session_id("replacement".into());
    for result in [
        Ok(crate::app::actions::DoctorPlanningOutcome::Report(
            "stale report".into(),
        )),
        Err("old failure".into()),
    ] {
        dispatch_task_result(
            TaskResult::DoctorFixPlanned {
                report_only: true,
                target: target.clone(),
                result,
            },
            &mut app,
        );
        assert_eq!(app.agents[&id].scrollback.len(), count);
    }
}

#[test]
fn doctor_report_from_removed_origin_does_not_fall_back_to_another_agent() {
    let mut app = test_app_with_agent();
    let target = doctor_target(&app, AgentId(0));
    app.agents.shift_remove(&AgentId(0));
    let other = AgentId(1);
    app.agents.insert(
        other,
        crate::test_util::make_agent_view(Some("other"), "/tmp"),
    );
    app.active_view = crate::app::root::ActiveView::Agent(other);
    for result in [
        Ok(crate::app::actions::DoctorPlanningOutcome::Report(
            "removed report".into(),
        )),
        Err("removed error".into()),
    ] {
        dispatch_task_result(
            TaskResult::DoctorFixPlanned {
                report_only: true,
                target: target.clone(),
                result,
            },
            &mut app,
        );
        assert!(app.agents[&other].scrollback.is_empty());
    }
}

#[test]
fn delete_session_stay_retires_active_target_and_preserves_a_peer_draft() {
    let mut app = test_app_with_agent();
    let removed = AgentId(0);
    let peer = AgentId(1);
    let session = make_test_agent_session(&app, peer, "peer-stays");
    let mut view = AgentView::new(session, ScrollbackState::new());
    view.prompt.set_text("peer draft");
    app.agents.insert(peer, view);
    dispatch_task_result(
        TaskResult::DeleteSessionComplete {
            bindings: session_delete_bindings(&app, &("test-session")),
            session_id: "test-session".into(),
            after: crate::app::actions::AfterSessionDelete::Stay,
        },
        &mut app,
    );
    assert!(!app.agents.contains_key(&removed));
    assert_eq!(app.agents[&peer].prompt.text(), "peer draft");
    assert!(!matches!(app.active_view, ActiveView::Agent(id) if id == removed));
}

#[test]
fn delete_session_failure_preserves_confirmed_owner_or_releases_uncertain_views_for_resume() {
    for runtime_invalidated in [Some(false), Some(true), None] {
        let mut app = test_app_with_agent();
        let target = AgentId(0);
        let peer = AgentId(1);
        let session = make_test_agent_session(&app, peer, "delete-peer");
        let mut view = AgentView::new(session, ScrollbackState::new());
        view.prompt.set_text("peer draft stays");
        app.agents.insert(peer, view);
        app.next_agent_id = 2;
        let agent = app.agents.get_mut(&target).unwrap();
        agent.prompt.set_text("target recoverable draft");
        agent.session.state = AgentState::TurnRunning;
        let child = crate::app::agent_view::test_agent_view(Some("old-child"), "/tmp".into());
        agent
            .subagent_views
            .insert("old-child".into(), Box::new(child));
        dispatch_task_result(
            TaskResult::DeleteSessionFailed {
                bindings: session_delete_bindings(&app, &("test-session")),
                session_id: "test-session".into(),
                error: "deletion refused".into(),
                runtime_invalidated,
            },
            &mut app,
        );
        if runtime_invalidated == Some(false) {
            assert!(app.agents[&target].session.state.is_turn_running());
            assert!(app.agents[&target].subagent_views.contains_key("old-child"));
            assert_eq!(app.active_view, ActiveView::Agent(target));
        } else {
            assert!(!app.agents.contains_key(&target));
            assert!(find_agent_view_by_session_id(&mut app.agents, "old-child").is_none());
            let effects =
                dispatch_load_session(&mut app, "test-session".into(), Some("/tmp".into()));
            assert!(effects.iter().any(|effect| matches!(effect,Effect::LoadSession {session_id,..} if session_id == "test-session")), "resume must load, not focus a dead page: {effects:?}");
        }
        assert_eq!(app.agents[&peer].prompt.text(), "peer draft stays");
    }
}

#[test]
fn delete_session_late_failure_preserves_a_replacement_identity() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents
        .get_mut(&id)
        .unwrap()
        .bind_session_id(event_model::SessionId::new("replacement"));
    dispatch_task_result(
        TaskResult::DeleteSessionFailed {
            bindings: session_delete_bindings(&app, &("test-session")),
            session_id: "test-session".into(),
            error: "old request".into(),
            runtime_invalidated: Some(true),
        },
        &mut app,
    );
    assert_eq!(
        app.agents[&id]
            .session
            .session_id
            .as_ref()
            .unwrap()
            .0
            .as_ref(),
        "replacement"
    );
    assert_eq!(app.active_view, ActiveView::Agent(id));
}

#[test]
fn delete_session_last_failure_has_visible_recovery_on_welcome() {
    let mut app = test_app_with_agent();
    dispatch_task_result(
        TaskResult::DeleteSessionFailed {
            bindings: session_delete_bindings(&app, &("test-session")),
            session_id: "test-session".into(),
            error: "transport lost".into(),
            runtime_invalidated: None,
        },
        &mut app,
    );
    assert!(app.agents.is_empty());
    assert_eq!(app.active_view, ActiveView::Welcome);
    assert!(app.welcome_toast.as_ref().unwrap().0.contains("/resume"));
}

#[test]
fn delete_session_late_failure_does_not_retire_a_new_binding_of_the_same_history() {
    for same_agent in [false, true] {
        let mut app = test_app_with_agent();
        if same_agent {
            let agent = app.agents.get_mut(&AgentId(0)).unwrap();
            agent.unbind_session_id();
            agent.bind_session_id(event_model::SessionId::new("test-session"));
        } else {
            close_session_and_ack(&mut app, AgentId(0));
            dispatch_load_session(&mut app, "test-session".into(), Some("/tmp".into()));
        }
        let ActiveView::Agent(replacement) = app.active_view else {
            panic!("replacement view");
        };
        dispatch_task_result(
            TaskResult::DeleteSessionFailed {
                bindings: vec![(AgentId(0), 0)],
                session_id: "test-session".into(),
                error: "old request after teardown".into(),
                runtime_invalidated: Some(true),
            },
            &mut app,
        );
        assert!(
            app.agents.contains_key(&replacement),
            "the old request does not own a fresh binding"
        );
    }
}

#[test]
fn delete_session_late_success_preserves_a_replacement_binding_and_its_registry() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let old_scope = session_delete_bindings(&app, "test-session");
    let agent = app.agents.get_mut(&id).unwrap();
    agent.unbind_session_id();
    agent.bind_session_id(event_model::SessionId::new("test-session"));
    agent.prompt.set_text("new binding draft");
    let effects = dispatch_task_result(
        TaskResult::DeleteSessionComplete {
            bindings: old_scope,
            session_id: "test-session".into(),
            after: crate::app::actions::AfterSessionDelete::Welcome,
        },
        &mut app,
    );
    assert_eq!(app.active_view, ActiveView::Agent(id));
    assert_eq!(app.agents[&id].prompt.text(), "new binding draft");
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::UnregisterActiveSession { .. }))
    );
}

#[test]
fn missing_session_model_rejection_only_recovers_its_current_control() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let model = grow_runtime::types::ModelId::new("model");
    let stale = begin_model_control(&mut app, id, model.clone(), None);
    let current = begin_model_control(&mut app, id, model.clone(), None);
    let reject = |control_token| {
        Action::TaskComplete(TaskResult::SwitchModelComplete {
            agent_id: id,
            session_id: event_model::SessionId::new("test-session"),
            control_token,
            model_id: model.clone(),
            effort: None,
            result: Err(ControlRequestFailure {
                session_missing: true,
                terminal_published: false,
                message: "unknown session id".into(),
            }),
        })
    };
    assert!(dispatch(reject(stale), &mut app).is_empty());
    let effects = dispatch(reject(current), &mut app);
    assert!(
        matches!(effects.as_slice(), [Effect::ResyncSession { session_id, .. }]
        if session_id.0.as_ref() == "test-session")
    );
}

#[test]
fn missing_session_child_model_rejection_does_not_reload_the_parent() {
    let mut app = test_app_with_agent();
    let root = AgentId(0);
    let sid = event_model::SessionId::new("finished-child");
    let model_id = grow_runtime::types::ModelId::new("model");
    let mut child = make_test_agent_session(&app, AgentId(99), sid.0.as_ref());
    let (control_token, _) = child
        .enqueue_control(crate::app::session::PendingSessionControl::Model {
            model_id: model_id.clone(),
            effort: None,
            effort_patch: false,
        })
        .unwrap();
    app.agents.get_mut(&root).unwrap().insert_subagent_view(
        sid.0.to_string(),
        Box::new(AgentView::new(child, ScrollbackState::new())),
    );
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SwitchModelComplete {
            agent_id: root,
            session_id: sid,
            control_token,
            model_id,
            effort: None,
            result: Err(ControlRequestFailure {
                session_missing: true,
                terminal_published: false,
                message: "unknown session id".into(),
            }),
        }),
        &mut app,
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::ResyncSession { .. }))
    );
    assert!(app.agents[&root].session_reload.is_none());
}
