//! Tests for turn cancellation, subagent kills, and cancel preferences.

use super::*;

#[test]
fn demote_dispatch_shows_async_react_notice_without_side_effects() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    assert!(dispatch(Action::DemoteToBackground, &mut app).is_empty());
    assert!(
        app.agents[&id]
            .toast
            .as_ref()
            .is_some_and(|(s, _)| s.message.contains("Solaris Async ReAct"))
    );
}

/// Regression (leader mode): a queued prompt's parked `session/prompt` RPC
/// can resolve as an *error* — e.g. its `respond_to` is dropped on the
/// leader when the prompt is removed from the shared queue, surfacing as
/// `Internal error: "session failed to respond"`. An `event_model::Error` carries
/// no `promptId`, so before the Err-arm gate this error was misattributed
/// to the running turn and rendered as a spurious "Turn failed", detonating
/// an unrelated in-flight turn. The handler now gates the Err arm on the
/// `prompt_id` the pager minted for that RPC: an error whose id is NOT the
/// running turn is discarded; the running turn is left untouched.
#[test]
fn queued_prompt_rpc_error_does_not_kill_running_turn() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    // First prompt drains immediately → Running. Capture its prompt_id.
    let effects = dispatch(Action::SendPrompt("running".into()), &mut app);
    let running_pid = match &effects[0] {
        Effect::SendPrompt { prompt_id, .. } => prompt_id.clone(),
        other => panic!("expected SendPrompt, got {other:?}"),
    };
    assert!(app.agents[&id].session.state.is_turn_running());
    assert_eq!(
        app.agents[&id].session.current_prompt_id.as_deref(),
        Some(running_pid.as_str())
    );

    // Second prompt typed while running → immediate server-authoritative
    // send (queued at the leader). Capture its prompt_id.
    let effects = dispatch(Action::SendPrompt("queued".into()), &mut app);
    let queued_pid = match &effects[0] {
        Effect::SendPrompt { prompt_id, .. } => prompt_id.clone(),
        other => panic!("expected immediate SendPrompt, got {other:?}"),
    };
    assert_ne!(running_pid, queued_pid);

    let scrollback_before = app.agents[&id].scrollback.len();

    // The queued prompt is removed; its parked RPC resolves Err.
    let effects = dispatch(
        Action::TaskComplete(TaskResult::PromptResponse {
            agent_id: id,
            result: Err("Internal error: session failed to respond".to_string()),
            http_status: None,
            prompt_id: Some(queued_pid.clone()),
        }),
        &mut app,
    );

    // Discarded: no effects, running turn untouched, no "Turn failed" block.
    assert!(
        effects.is_empty(),
        "a queued prompt's RPC error must be discarded, got {effects:?}"
    );
    assert!(
        app.agents[&id].session.state.is_turn_running(),
        "the running turn must survive a queued prompt's RPC error"
    );
    assert_eq!(
        app.agents[&id].session.current_prompt_id.as_deref(),
        Some(running_pid.as_str()),
        "current_prompt_id must still point at the running turn"
    );
    assert_eq!(
        app.agents[&id].scrollback.len(),
        scrollback_before,
        "no TurnFailed block may be pushed for a non-running prompt's error"
    );

    // Sanity: an error for the ACTUAL running prompt is NOT discarded — it
    // ends the turn and renders the failure.
    let _ = dispatch(
        Action::TaskComplete(TaskResult::PromptResponse {
            agent_id: id,
            result: Err("upstream boom".to_string()),
            http_status: None,
            prompt_id: Some(running_pid.clone()),
        }),
        &mut app,
    );
    assert!(
        !app.agents[&id].session.state.is_turn_running(),
        "the running turn's own error must end the turn"
    );
    assert!(
        app.agents[&id].scrollback.len() > scrollback_before,
        "the running turn's own error must render a failure block"
    );
}

#[test]
fn cancel_turn_without_subagents_cancels_immediately() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert_eq!(effects.len(), 1);
    assert!(matches!(
        &effects[0],
        Effect::CancelTurn {
            cancel_subagents: true,
            ..
        }
    ));
    assert!(app.agents[&id].session.state.is_cancelling());
}

#[test]
fn cancel_turn_forwards_trigger_hint_to_effect() {
    // The key/mouse producer sets `cancel_trigger_hint` (here ESC) before
    // dispatching CancelTurn; `do_cancel_turn` must forward it onto
    // `Effect::CancelTurn.trigger` (→ `_meta.cancelTrigger`) and consume it.
    // This is the same plumbing the Ctrl+C end-to-end test exercises; only
    // the `CancelTrigger` value differs across producers (esc/ctrl_c/mouse).
    use crate::app::actions::CancelTrigger;
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.cancel_trigger_hint = Some(CancelTrigger::Esc);
    }

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert!(matches!(
        &effects[0],
        Effect::CancelTurn {
            trigger: Some(CancelTrigger::Esc),
            ..
        }
    ));
    // One-shot: consumed when the cancel is built.
    assert_eq!(app.agents[&id].cancel_trigger_hint, None);
}

#[test]
fn cancel_turn_without_trigger_hint_sends_none() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert!(matches!(
        &effects[0],
        Effect::CancelTurn { trigger: None, .. }
    ));
}

#[test]
fn cancel_turn_leaves_shared_queue_for_agent_to_drain() {
    use grow_runtime::queue::DraftQueueItem;
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.server_queue.replace_authoritative(vec![
            DraftQueueItem {
                id: "q1".into(),
                version: 1,
                text: "first queued".into(),
                attachments: Vec::new(),
                skill_information: None,
                held_by_edit_id: None,
            },
            DraftQueueItem {
                id: "q2".into(),
                version: 1,
                text: "second queued".into(),
                attachments: Vec::new(),
                skill_information: None,
                held_by_edit_id: None,
            },
        ]);
        assert!(agent.prompt.text().is_empty());
    }

    let effects = dispatch(Action::CancelTurn, &mut app);

    // The input box is left untouched — the front queued prompt is NOT
    // pulled back into it (it runs next on the agent instead).
    assert!(
        app.agents[&id].prompt.text().is_empty(),
        "cancel must not restore a queued prompt into the input"
    );
    // The local mirror is left intact; the agent's rebroadcast drives the
    // queue, so the pager must not predict the post-cancel order.
    let q = app.agents[&id].session.server_queue.items();
    assert_eq!(
        q.len(),
        2,
        "cancel must not mutate the shared queue locally"
    );
    assert_eq!(q[0].id, "q1");
    assert_eq!(q[1].id, "q2");
    // A plain CancelTurn is emitted (no queued-prompt id threaded, no
    // separate QueueRemove) — the agent tears down the running turn and
    // promotes q1 as the next turn.
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CancelTurn { .. })),
        "must emit CancelTurn, got {effects:?}"
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::QueueRemove { .. })),
        "must NOT emit a separate QueueRemove on cancel"
    );
}

#[test]
fn cancel_turn_with_running_subagents_shows_panel() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .subagent_sessions
        .insert("child-1".into(), make_test_subagent("child-1", "sa-1"));

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert!(effects.is_empty());
    assert!(app.agents[&id].cancel_turn_view.is_some());
    assert_eq!(
        app.agents[&id]
            .cancel_turn_view
            .as_ref()
            .unwrap()
            .running_count,
        1
    );
    assert!(app.agents[&id].session.state.is_turn_running());
}

#[test]
fn cancel_turn_choice_stop_running_sends_cancel_true() {
    use crate::views::modal::CancelTurnChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(
        Action::CancelTurnChoice(CancelTurnChoice::StopRunning),
        &mut app,
    );

    assert_eq!(effects.len(), 1);
    assert!(matches!(
        &effects[0],
        Effect::CancelTurn {
            cancel_subagents: true,
            ..
        }
    ));
    assert!(app.agents[&id].session.state.is_cancelling());
}

#[test]
fn cancel_turn_choice_continue_to_run_sends_cancel_false() {
    use crate::views::modal::CancelTurnChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(
        Action::CancelTurnChoice(CancelTurnChoice::ContinueToRun),
        &mut app,
    );

    assert_eq!(effects.len(), 1);
    assert!(matches!(
        &effects[0],
        Effect::CancelTurn {
            cancel_subagents: false,
            ..
        }
    ));
    assert!(app.agents[&id].session.state.is_cancelling());
}

#[test]
fn cancel_turn_choice_after_turn_finished_is_noop() {
    use crate::views::modal::CancelTurnChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    assert!(app.agents[&id].session.state.is_idle());

    let effects = dispatch(
        Action::CancelTurnChoice(CancelTurnChoice::StopRunning),
        &mut app,
    );

    assert!(effects.is_empty());
    assert!(app.agents[&id].session.state.is_idle());
}

// ── Goal interrupt panel ────────────────────────────────────────────────

/// Goal Active + running turn: an interrupt gesture ALWAYS opens the Goal
/// panel — even when a non-Goal "always stop" preference is set — and sends no
/// effect. This is the core product decision (Goal interrupts always ask).
#[test]
fn goal_active_cancel_opens_panel_ignoring_pref() {
    use crate::app::session::GoalDisplayState;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.goal_state = Some(GoalDisplayState::test_stub());
        agent.session.state = AgentState::TurnRunning;
        agent.cancel_subagents_preference = Some(true); // must be ignored
    }

    let effects = dispatch(Action::CancelTurn, &mut app);
    assert!(effects.is_empty(), "no silent cancel: {effects:?}");
    let agent = app.agents.get(&id).unwrap();
    assert!(
        agent.goal_interrupt_view.is_some(),
        "the Goal panel must open"
    );
    assert!(
        agent.session.state.is_turn_running(),
        "the turn is untouched until an explicit choice"
    );
}

/// Panel choice count follows running subagents: 2 entries without, 3 with.
#[test]
fn goal_panel_choice_count_follows_subagents() {
    use crate::app::session::GoalDisplayState;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.goal_state = Some(GoalDisplayState::test_stub());
        agent.session.state = AgentState::TurnRunning;
    }
    let _ = dispatch(Action::CancelTurn, &mut app);
    assert_eq!(
        app.agents[&id]
            .goal_interrupt_view
            .as_ref()
            .unwrap()
            .choices
            .len(),
        2,
        "no subagents → Pause goal + Stop this turn only"
    );

    // Re-open with a running subagent → third entry appears.
    app.agents.get_mut(&id).unwrap().goal_interrupt_view = None;
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .subagent_sessions
        .insert(
            "sa-1".into(),
            crate::app::agent_view::test_fixtures::running_subagent_info("child-1"),
        );
    let _ = dispatch(Action::CancelTurn, &mut app);
    assert_eq!(
        app.agents[&id]
            .goal_interrupt_view
            .as_ref()
            .unwrap()
            .choices
            .len(),
        3,
        "running subagent → Stop turn + subagents appears"
    );
}

/// "Pause goal" (with an active turn) maps to a cancel that carries the
/// explicit pause intent: `{ pause_goal: true, cancel_subagents: false }`.
#[test]
fn goal_pause_choice_maps_to_cancel_with_pause() {
    use crate::views::modal::GoalInterruptChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(
        Action::GoalInterruptChoice(GoalInterruptChoice::PauseGoal),
        &mut app,
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::CancelTurn {
            cancel_subagents: false,
            pause_goal: true,
            ..
        }]
    ));
    assert!(app.agents[&id].session.state.is_cancelling());
}

/// "Stop this turn only" keeps the Goal Active: no pause intent.
#[test]
fn goal_stop_turn_only_maps_to_cancel_without_pause() {
    use crate::views::modal::GoalInterruptChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(
        Action::GoalInterruptChoice(GoalInterruptChoice::StopTurnOnly),
        &mut app,
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::CancelTurn {
            cancel_subagents: false,
            pause_goal: false,
            ..
        }]
    ));
    assert!(app.agents[&id].session.state.is_cancelling());
}

/// "Stop turn + subagents": cancel with subagents, no pause intent.
#[test]
fn goal_stop_turn_and_subagents_maps_to_cancel_subagents() {
    use crate::views::modal::GoalInterruptChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(
        Action::GoalInterruptChoice(GoalInterruptChoice::StopTurnAndSubagents),
        &mut app,
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::CancelTurn {
            cancel_subagents: true,
            pause_goal: false,
            ..
        }]
    ));
    assert!(app.agents[&id].session.state.is_cancelling());
}

/// Goal Active with NO running turn (gap / verifying / planning): the panel
/// offers pause only, and choosing it routes through the `/goal pause`
/// command plane — never a fake turn-cancel, no Cancelling state.
#[test]
fn goal_active_without_turn_pause_routes_command_plane() {
    use crate::app::session::GoalDisplayState;
    use crate::views::modal::GoalInterruptChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.goal_state = Some(GoalDisplayState::test_stub());
        // Idle: no turn running.
    }
    let _ = dispatch(Action::CancelTurn, &mut app);
    let agent = app.agents.get(&id).unwrap();
    let view = agent.goal_interrupt_view.as_ref().expect("panel opens");
    assert_eq!(view.choices.len(), 1, "pause-only panel");
    assert!(agent.session.state.is_idle());

    let effects = dispatch(
        Action::GoalInterruptChoice(GoalInterruptChoice::PauseGoal),
        &mut app,
    );
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::ExecuteSlashCommand { request, .. } if request.command == "/goal pause"
        )),
        "no-turn pause must route through the /goal pause command plane: {effects:?}"
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::CancelTurn { .. })),
        "no fake turn-cancel"
    );
    assert!(
        app.agents[&id].session.state.is_idle(),
        "no Cancelling without a turn"
    );
}

/// A stuck-turn retry replays the last explicit Goal-interrupt intent: after
/// "Stop this turn only", a second gesture while `TurnCancelling` re-sends
/// with `pause_goal: false` (never a new default).
#[test]
fn goal_retry_replays_last_interrupt_without_pause() {
    use crate::views::modal::GoalInterruptChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.goal_state = Some(crate::app::session::GoalDisplayState::test_stub());
    }
    // First gesture: StopTurnOnly (stashes the intent).
    let _ = dispatch(
        Action::GoalInterruptChoice(GoalInterruptChoice::StopTurnOnly),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_cancelling());

    // Retry while Cancelling: replays pause_goal=false + cancel_subagents=false.
    let effects = dispatch(Action::CancelTurn, &mut app);
    assert!(matches!(
        effects.as_slice(),
        [Effect::CancelTurn {
            cancel_subagents: false,
            pause_goal: false,
            ..
        }]
    ));
}
#[test]
fn cancel_turn_choice_after_subagents_finished_still_cancels() {
    use crate::views::modal::CancelTurnChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let mut info = make_test_subagent("child-1", "sa-1");
    info.finished = true;
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .subagent_sessions
        .insert("child-1".into(), info);

    let effects = dispatch(
        Action::CancelTurnChoice(CancelTurnChoice::StopRunning),
        &mut app,
    );

    assert_eq!(effects.len(), 1);
    assert!(matches!(
        &effects[0],
        Effect::CancelTurn {
            cancel_subagents: true,
            ..
        }
    ));
    assert!(app.agents[&id].session.state.is_cancelling());
}

#[test]
fn cancel_turn_double_dispatch_falls_through_when_panel_open() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .subagent_sessions
        .insert("child-1".into(), make_test_subagent("child-1", "sa-1"));

    // First CancelTurn shows the panel.
    let effects = dispatch(Action::CancelTurn, &mut app);
    assert!(effects.is_empty());
    assert!(app.agents[&id].cancel_turn_view.is_some());

    // Second CancelTurn falls through (panel already open) and cancels.
    let effects = dispatch(Action::CancelTurn, &mut app);
    assert_eq!(effects.len(), 1);
    assert!(matches!(
        &effects[0],
        Effect::CancelTurn {
            cancel_subagents: true,
            ..
        }
    ));
    assert!(app.agents[&id].session.state.is_cancelling());
}

#[test]
fn cancel_turn_when_idle_does_nothing() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    assert!(app.agents[&id].session.state.is_idle());

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert!(effects.is_empty());
    assert!(app.agents[&id].session.state.is_idle());
}

#[test]
fn cancel_turn_when_already_cancelling_resends_cancel() {
    // A cancel that was sent but never resolved (lost notification or
    // lost turn-end response) used to make every further
    // Esc a silent no-op, permanently stranding the pane on
    // "Cancelling…". Cancelling again must RE-SEND the (idempotent)
    // cancel instead.
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnCancelling;

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert!(
        matches!(
            effects.as_slice(),
            [Effect::CancelTurn {
                cancel_subagents: true,
                ..
            }]
        ),
        "cancel while cancelling must re-send the cancel, got {effects:?}"
    );
    assert!(app.agents[&id].session.state.is_cancelling());
}

#[test]
fn cancel_turn_retry_honors_subagent_preference() {
    // The retry skips the subagent panel (the choice was already made on
    // the first cancel) but must reuse the remembered preference.
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnCancelling;
        agent.cancel_subagents_preference = Some(false);
    }

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert!(matches!(
        effects.as_slice(),
        [Effect::CancelTurn {
            cancel_subagents: false,
            ..
        }]
    ));
}

#[test]
fn cancel_during_turn_submitting_settles_on_absent_without_hanging() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let send_effects = dispatch(Action::SendPrompt("slow hook prompt".into()), &mut app);
    let pid = match send_effects.as_slice() {
        [Effect::SendPrompt { prompt_id, .. }] => prompt_id.clone(),
        other => panic!("expected Effect::SendPrompt, got {other:?}"),
    };
    assert!(app.agents[&id].session.state.is_turn_submitting());

    // Disable rewind so CancelTurn takes the standard TurnCancelResolved path.
    app.cancel_rewind_enabled = false;
    let cancel_effects = dispatch(Action::CancelTurn, &mut app);
    let (session_id, binding_epoch) = match cancel_effects.as_slice() {
        [Effect::CancelTurn {
            agent_id,
            session_id,
            binding_epoch,
            prompt_id,
            rewind_prompt: None,
            ..
        }] if *agent_id == id && prompt_id.as_deref() == Some(pid.as_str()) => {
            (session_id.clone(), *binding_epoch)
        }
        other => panic!("expected Effect::CancelTurn for submitting prompt, got {other:?}"),
    };
    assert!(app.agents[&id].session.state.is_cancelling());

    // Solaris has no turn yet (hook still running / pre-submit) -> Absent settles cleanly.
    let effects = dispatch(
        Action::TaskComplete(TaskResult::TurnCancelResolved {
            agent_id: id,
            session_id,
            binding_epoch,
            prompt_id: Some(pid),
            error: None,
            status: Some(grow_runtime::PromptStatusSnapshot::Absent),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(
        app.agents[&id].session.state.is_idle(),
        "cancelling during TurnSubmitting with Absent status must return cleanly to Idle"
    );
    assert!(app.agents[&id].session.current_prompt_id.is_none());
}

#[test]
fn cancel_error_while_running_reverts_to_turn_running_with_toast() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = app.agents[&id].session.session_id.clone().unwrap();
    let epoch = app.agents[&id].session_binding_epoch;
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnCancelling;
        agent.session.current_prompt_id = Some("pid-running".into());
    }

    dispatch(
        Action::TaskComplete(TaskResult::TurnCancelResolved {
            agent_id: id,
            session_id: sid,
            binding_epoch: epoch,
            prompt_id: Some("pid-running".into()),
            error: Some("cancel rejected".into()),
            status: Some(grow_runtime::PromptStatusSnapshot::Running { turn_start_ms: 1 }),
        }),
        &mut app,
    );

    let agent = &app.agents[&id];
    assert!(
        matches!(agent.session.state, AgentState::TurnRunning),
        "cancel error while still running must restore TurnRunning so user can retry"
    );
    assert!(
        agent
            .toast
            .as_ref()
            .is_some_and(|(t, _)| t.message.contains("cancel rejected"))
    );
}

#[test]
fn cancel_error_on_already_terminal_turn_finalizes_once() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = app.agents[&id].session.session_id.clone().unwrap();
    let epoch = app.agents[&id].session_binding_epoch;
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnCancelling;
        agent.session.current_prompt_id = Some("pid-done".into());
        agent.session.turn_started_at = Some(std::time::Instant::now());
    }

    dispatch(
        Action::TaskComplete(TaskResult::TurnCancelResolved {
            agent_id: id,
            session_id: sid,
            binding_epoch: epoch,
            prompt_id: Some("pid-done".into()),
            error: Some("no active turn".into()),
            status: Some(grow_runtime::PromptStatusSnapshot::Terminal {
                stop_reason: "end_turn".into(),
                agent_result: None,
            }),
        }),
        &mut app,
    );

    assert!(app.agents[&id].session.state.is_idle());
    let completed = (0..app.agents[&id].scrollback.len())
        .filter(|&i| {
            matches!(
                app.agents[&id].scrollback.entry(i).map(|e| &e.block),
                Some(RenderBlock::SessionEvent(ev))
                    if matches!(ev.event, SessionEvent::TurnCompleted { .. })
            )
        })
        .count();
    assert_eq!(completed, 1);
}

#[test]
fn cancel_resolved_ok_while_running_defers_to_lossless_stream_and_terminal_finalizes_once() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = app.agents[&id].session.session_id.clone().unwrap();
    let epoch = app.agents[&id].session_binding_epoch;
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnCancelling;
        agent.session.current_prompt_id = Some("pid-cancel".into());
        agent.session.turn_started_at = Some(std::time::Instant::now());
    }

    // Ok cancel while Solaris still reports Running defers settlement to the lossless stream.
    dispatch(
        Action::TaskComplete(TaskResult::TurnCancelResolved {
            agent_id: id,
            session_id: sid.clone(),
            binding_epoch: epoch,
            prompt_id: Some("pid-cancel".into()),
            error: None,
            status: Some(grow_runtime::PromptStatusSnapshot::Running { turn_start_ms: 1 }),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_cancelling());

    // Stale binding_epoch reply with Absent or Terminal must not close the active turn.
    dispatch(
        Action::TaskComplete(TaskResult::TurnCancelResolved {
            agent_id: id,
            session_id: sid.clone(),
            binding_epoch: epoch.wrapping_add(1),
            prompt_id: Some("pid-cancel".into()),
            error: None,
            status: Some(grow_runtime::PromptStatusSnapshot::Terminal {
                stop_reason: "cancelled".into(),
                agent_result: None,
            }),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_cancelling());

    // Ok cancel when Solaris already reports Terminal (e.g., retry Ctrl+C or missed terminal)
    // finalizes immediately via first-wins, and a late duplicate TurnCancelled is ignored.
    dispatch(
        Action::TaskComplete(TaskResult::TurnCancelResolved {
            agent_id: id,
            session_id: sid.clone(),
            binding_epoch: epoch,
            prompt_id: Some("pid-cancel".into()),
            error: None,
            status: Some(grow_runtime::PromptStatusSnapshot::Terminal {
                stop_reason: "cancelled".into(),
                agent_result: None,
            }),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_idle());
    crate::app::runtime_handler::handle_runtime_event(
        grow_runtime::RuntimeEventEnvelope::session(
            sid.0.to_string(),
            grow_runtime::RuntimeEvent::TurnCancelled {
                conversation_id: "main".into(),
                turn_id: "t-cancel".into(),
                prompt_id: Some("pid-cancel".into()),
            },
        ),
        &mut app,
    );
    let cancelled_markers = (0..app.agents[&id].scrollback.len())
        .filter(|&i| {
            matches!(
                app.agents[&id].scrollback.entry(i).map(|e| &e.block),
                Some(RenderBlock::SessionEvent(ev))
                    if matches!(ev.event, SessionEvent::TurnCancelled { .. })
            )
        })
        .count();
    assert_eq!(
        cancelled_markers, 1,
        "TurnCancelResolved(Terminal) + duplicate TurnCancelled must produce exactly one marker"
    );

    // Queued status clears TurnCancelling back to Idle cleanly.
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnCancelling;
        agent.session.current_prompt_id = Some("pid-queued".into());
    }
    dispatch(
        Action::TaskComplete(TaskResult::TurnCancelResolved {
            agent_id: id,
            session_id: sid,
            binding_epoch: epoch,
            prompt_id: Some("pid-queued".into()),
            error: None,
            status: Some(grow_runtime::PromptStatusSnapshot::Queued { position: 0 }),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_idle());
}

#[test]
fn failed_withdrawal_reconciles_fallback_status_without_watchdog() {
    // 1. Cancel committed (TurnCancelled suppressed while withdrawing) then rewind failed ->
    //    fallback_status Terminal("cancelled") settles TurnCancelling to Idle.
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    dispatch(Action::SendPrompt("withdraw me".into()), &mut app);
    let effects = dispatch(Action::CancelTurn, &mut app);
    let Effect::CancelTurn {
        session_id,
        rewind_prompt: Some(pid),
        ..
    } = &effects[0]
    else {
        panic!("expected targeted withdrawal");
    };
    assert!(app.agents[&id].session.is_withdrawing_prompt());
    dispatch(
        Action::TaskComplete(TaskResult::PromptWithdrawalComplete {
            session_id: session_id.clone(),
            prompt_id: pid.clone(),
            result: Err("conversation advanced".into()),
            fallback_status: Some(grow_runtime::PromptStatusSnapshot::Terminal {
                stop_reason: "cancelled".into(),
                agent_result: None,
            }),
        }),
        &mut app,
    );
    assert!(
        app.agents[&id].session.state.is_idle(),
        "Terminal fallback must finalize cancelling turn after failed withdrawal"
    );

    // 2. Withdrawal failed before cancel while turn is still Running -> reverts to TurnRunning.
    let mut app = test_app_with_agent();
    dispatch(Action::SendPrompt("still running".into()), &mut app);
    let effects = dispatch(Action::CancelTurn, &mut app);
    let Effect::CancelTurn {
        session_id,
        rewind_prompt: Some(pid),
        ..
    } = &effects[0]
    else {
        panic!("expected targeted withdrawal");
    };
    dispatch(
        Action::TaskComplete(TaskResult::PromptWithdrawalComplete {
            session_id: session_id.clone(),
            prompt_id: pid.clone(),
            result: Err("busy".into()),
            fallback_status: Some(grow_runtime::PromptStatusSnapshot::Running { turn_start_ms: 1 }),
        }),
        &mut app,
    );
    assert!(
        matches!(app.agents[&id].session.state, AgentState::TurnRunning),
        "Running fallback must revert TurnCancelling back to TurnRunning"
    );
}

#[test]
fn turn_reconciled_handles_terminal_queued_absent_and_stale_binding() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = app.agents[&id].session.session_id.clone().unwrap();
    let epoch = app.agents[&id].session_binding_epoch;

    // 1. Slow hook in TurnSubmitting + Absent snapshot reconciliation leaves TurnSubmitting intact.
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnSubmitting;
        agent.session.current_prompt_id = Some("pid-hook".into());
    }
    dispatch(
        Action::TaskComplete(TaskResult::TurnReconciled {
            agent_id: id,
            session_id: sid.clone(),
            binding_epoch: epoch,
            prompt_id: Some("pid-hook".into()),
            status: Some(grow_runtime::PromptStatusSnapshot::Absent),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_turn_submitting());

    // 2. TurnSubmitting + Queued returns cleanly to Idle.
    dispatch(
        Action::TaskComplete(TaskResult::TurnReconciled {
            agent_id: id,
            session_id: sid.clone(),
            binding_epoch: epoch,
            prompt_id: Some("pid-hook".into()),
            status: Some(grow_runtime::PromptStatusSnapshot::Queued { position: 0 }),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_idle());
    assert!(app.agents[&id].session.current_prompt_id.is_none());

    // 3. Running bash turn + Absent leaves TurnRunning untouched (bash turns aren't in Solaris turns()).
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("pid-bash".into());
        agent.bash_turn = true;
    }
    dispatch(
        Action::TaskComplete(TaskResult::TurnReconciled {
            agent_id: id,
            session_id: sid.clone(),
            binding_epoch: epoch,
            prompt_id: Some("pid-bash".into()),
            status: Some(grow_runtime::PromptStatusSnapshot::Absent),
        }),
        &mut app,
    );
    assert!(matches!(app.agents[&id].session.state, AgentState::TurnRunning));
    app.agents.get_mut(&id).unwrap().bash_turn = false;

    // 4. Stale binding_epoch Terminal reply is discarded; matching binding finalizes once.
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("pid-terminal".into());
        agent.session.turn_started_at = Some(std::time::Instant::now());
    }
    dispatch(
        Action::TaskComplete(TaskResult::TurnReconciled {
            agent_id: id,
            session_id: sid.clone(),
            binding_epoch: epoch.wrapping_add(1),
            prompt_id: Some("pid-terminal".into()),
            status: Some(grow_runtime::PromptStatusSnapshot::Terminal {
                stop_reason: "end_turn".into(),
                agent_result: None,
            }),
        }),
        &mut app,
    );
    assert!(matches!(app.agents[&id].session.state, AgentState::TurnRunning));

    dispatch(
        Action::TaskComplete(TaskResult::TurnReconciled {
            agent_id: id,
            session_id: sid,
            binding_epoch: epoch,
            prompt_id: Some("pid-terminal".into()),
            status: Some(grow_runtime::PromptStatusSnapshot::Terminal {
                stop_reason: "end_turn".into(),
                agent_result: None,
            }),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_idle());
    let markers = (0..app.agents[&id].scrollback.len())
        .filter(|&index| {
            matches!(
                app.agents[&id].scrollback.entry(index).map(|entry| &entry.block),
                Some(RenderBlock::SessionEvent(event))
                    if matches!(event.event, SessionEvent::TurnCompleted { .. })
            )
        })
        .count();
    assert_eq!(markers, 1, "snapshot reconciliation must finalize exactly once");
}
#[test]
fn always_stop_preference_skips_panel() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;
    app.agents.get_mut(&id).unwrap().cancel_subagents_preference = Some(true);
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .subagent_sessions
        .insert("child-1".into(), make_test_subagent("child-1", "sa-1"));

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert_eq!(effects.len(), 1);
    assert!(matches!(
        &effects[0],
        Effect::CancelTurn {
            cancel_subagents: true,
            ..
        }
    ));
    assert!(app.agents[&id].cancel_turn_view.is_none());
}

#[test]
fn always_continue_preference_skips_panel() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;
    app.agents.get_mut(&id).unwrap().cancel_subagents_preference = Some(false);
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .subagent_sessions
        .insert("child-1".into(), make_test_subagent("child-1", "sa-1"));

    let effects = dispatch(Action::CancelTurn, &mut app);

    assert_eq!(effects.len(), 1);
    assert!(matches!(
        &effects[0],
        Effect::CancelTurn {
            cancel_subagents: false,
            ..
        }
    ));
    assert!(app.agents[&id].cancel_turn_view.is_none());
}

#[test]
fn always_stop_choice_sets_preference() {
    use crate::views::modal::CancelTurnChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(
        Action::CancelTurnChoice(CancelTurnChoice::AlwaysStop),
        &mut app,
    );

    assert_eq!(app.agents[&id].cancel_subagents_preference, Some(true));
    assert_eq!(
        app.current_ui.cancel_subagents_on_turn_cancel.as_deref(),
        Some("always_stop")
    );
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::PersistSetting {
            key: "cancel_subagents_on_turn_cancel",
            value: crate::settings::SettingValue::Enum("always_stop"),
            ..
        }
    )));
}

#[test]
fn always_continue_choice_sets_preference() {
    use crate::views::modal::CancelTurnChoice;

    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;

    let effects = dispatch(
        Action::CancelTurnChoice(CancelTurnChoice::AlwaysContinue),
        &mut app,
    );

    assert_eq!(app.agents[&id].cancel_subagents_preference, Some(false));
    assert_eq!(
        app.current_ui.cancel_subagents_on_turn_cancel.as_deref(),
        Some("always_continue")
    );
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::PersistSetting {
            key: "cancel_subagents_on_turn_cancel",
            value: crate::settings::SettingValue::Enum("always_continue"),
            ..
        }
    )));
}

#[test]
fn prompt_response_clears_cancel_turn_panel() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let agent = app.agents.get_mut(&id).unwrap();
    agent.session.state = AgentState::TurnRunning;
    agent.session.current_prompt_id = Some("prompt-1".into());
    agent.session.turn_started_at = Some(std::time::Instant::now());
    agent.cancel_turn_view = Some(crate::views::modal::CancelTurnViewState {
        active_idx: 0,
        running_count: 2,
    });

    dispatch(
        Action::TaskComplete(TaskResult::PromptResponse {
            agent_id: id,
            result: Ok(event_model::PromptResponse::new(event_model::StopReason::EndTurn).meta(
                serde_json::json!({ "promptId": "prompt-1" })
                    .as_object()
                    .cloned(),
            )),
            http_status: None,
            prompt_id: None,
        }),
        &mut app,
    );

    assert!(app.agents[&id].cancel_turn_view.is_none());
    assert!(app.agents[&id].session.state.is_idle());
}

#[test]
fn runtime_suspended_prompt_response_preserves_turn_and_stale_response_is_inert() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let effects = dispatch(Action::SendPrompt("keep running".into()), &mut app);
    let prompt_id = match &effects[0] {
        Effect::SendPrompt { prompt_id, .. } => prompt_id.clone(),
        other => panic!("expected SendPrompt, got {other:?}"),
    };
    {
        let session = &mut app.agents.get_mut(&id).unwrap().session;
        session.enqueue_prompt("queued FIFO prompt".into());
        session.pending_permission_count = 1;
    }
    let queue_before = app.agents[&id]
        .session
        .pending_prompts
        .iter()
        .map(|prompt| (prompt.id, prompt.text.clone()))
        .collect::<Vec<_>>();
    let scrollback_before = app.agents[&id].scrollback.len();

    let suspended_response = |response_prompt_id: &str| {
        event_model::PromptResponse::new(event_model::StopReason::Cancelled).meta(
            serde_json::json!({
                "sessionId": "test-session",
                "promptId": response_prompt_id,
                "grow/runtimeSuspended": {
                    "operationId": "suspend-op-1",
                    "checkpointSeq": 42
                }
            })
            .as_object()
            .cloned(),
        )
    };

    for response_prompt_id in [prompt_id.as_str(), "expired-prompt"] {
        let effects = dispatch(
            Action::TaskComplete(TaskResult::PromptResponse {
                agent_id: id,
                result: Ok(suspended_response(response_prompt_id)),
                http_status: None,
                prompt_id: Some(response_prompt_id.into()),
            }),
            &mut app,
        );
        assert!(effects.is_empty(), "suspension must not drain or finalize");
        let agent = &app.agents[&id];
        assert!(agent.session.state.is_turn_running());
        assert_eq!(
            agent.session.current_prompt_id.as_deref(),
            Some(prompt_id.as_str())
        );
        assert_eq!(
            agent
                .session
                .pending_prompts
                .iter()
                .map(|prompt| (prompt.id, prompt.text.clone()))
                .collect::<Vec<_>>(),
            queue_before,
            "queued FIFO work remains pending"
        );
        assert_eq!(agent.session.pending_permission_count, 1);
        assert_eq!(agent.scrollback.len(), scrollback_before);
    }
}

#[test]
fn cancel_after_first_activity_does_not_restore() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    dispatch(Action::SendPrompt("keep me".into()), &mut app);
    assert!(app.agents[&id].session.in_flight_prompt.is_some());
    // Simulate that the server emitted activity (the acp_handler
    // clear-on-first-activity hook would have cleared this).
    app.agents.get_mut(&id).unwrap().session.in_flight_prompt = None;
    let prompt_id = app.agents[&id]
        .session
        .current_prompt_id
        .clone()
        .expect("prompt identity");

    let effects = dispatch(Action::CancelTurn, &mut app);
    assert_eq!(effects.len(), 1);
    assert!(matches!(&effects[0], Effect::CancelTurn { .. }));

    // Prompt was NOT restored; user-prompt block stays; state is
    // the normal TurnCancelling (not the rewind-Idle).
    assert!(app.agents[&id].prompt.text().is_empty());
    assert_eq!(app.agents[&id].scrollback.len(), 1);
    assert!(app.agents[&id].session.state.is_cancelling());

    // PromptResponse arrives — TurnCancelled banner is pushed.
    dispatch(
        Action::TaskComplete(TaskResult::PromptResponse {
            agent_id: id,
            result: Ok(event_model::PromptResponse::new(event_model::StopReason::Cancelled).meta(
                serde_json::json!({ "promptId": prompt_id })
                    .as_object()
                    .cloned(),
            )),
            http_status: None,
            prompt_id: None,
        }),
        &mut app,
    );
    // user_prompt + TurnCancelled banner.
    assert_eq!(app.agents[&id].scrollback.len(), 2);
}

/// Ctrl+C rewind of a locally-drained combined turn must remove *every*
/// per-segment user bubble (not just the last) and restore the joined text.
#[test]
fn cancel_rewind_removes_all_combined_segment_blocks() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let (first_id, last_id) = {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("p-combo".into());
        // One bubble per original follow-up, as a combined drain paints them.
        let first_id = agent
            .scrollback
            .push_block(RenderBlock::user_prompt("first"));
        let last_id = agent
            .scrollback
            .push_block(RenderBlock::user_prompt("second"));
        agent.session.in_flight_prompt = Some(crate::app::session::InFlightPrompt {
            prompt_id: Some("p-combo".into()),
            admission_resolved: None,
            frozen_skill_selection: None,
            expected_turn_id: None,
            text: "first\n\nsecond".into(),
            images: Vec::new(),
            scrollback_entry: last_id,
            combined_scrollback_entries: vec![first_id],
            chip_elements: Vec::new(),
        });
        (first_id, last_id)
    };

    let _ = dispatch(Action::CancelTurn, &mut app);
    confirm_prompt_withdrawal(&mut app, id);

    let agent = &app.agents[&id];
    assert!(
        agent.scrollback.index_of_id(first_id).is_none(),
        "the earlier segment bubble must also be removed on rewind"
    );
    assert!(
        agent.scrollback.index_of_id(last_id).is_none(),
        "the primary segment bubble must be removed on rewind"
    );
    assert_eq!(
        agent.prompt.text(),
        "first\n\nsecond",
        "the joined combined text is restored into the composer"
    );
}

/// A cancel landing before first server activity must NOT rewind the stashed
/// in-flight prompt over a NEWER composer draft. Esc (and the mouse stop /
/// palette cancel) fire with the draft intact — unlike keyboard Ctrl+C,
/// which only cancels on an empty prompt — so the pristine rewind falls back
/// to the standard cancel and the draft survives.
#[test]
fn cancel_with_newer_draft_skips_pristine_rewind_and_keeps_draft() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sent_id = {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent.session.current_prompt_id = Some("p-sent".into());
        let sent_id = agent
            .scrollback
            .push_block(RenderBlock::user_prompt("sent prompt"));
        agent.session.in_flight_prompt = Some(crate::app::session::InFlightPrompt {
            prompt_id: Some("p-sent".into()),
            admission_resolved: None,
            frozen_skill_selection: None,
            expected_turn_id: None,
            text: "sent prompt".into(),
            images: Vec::new(),
            scrollback_entry: sent_id,
            combined_scrollback_entries: Vec::new(),
            chip_elements: Vec::new(),
        });
        // Typed WHILE the turn was starting — newer than the stash.
        agent.prompt.set_text("newer draft");
        sent_id
    };

    let effects = dispatch(Action::CancelTurn, &mut app);
    assert!(
        matches!(effects.as_slice(), [Effect::CancelTurn { .. }]),
        "cancel still flies to the server, got {effects:?}"
    );

    let agent = &app.agents[&id];
    assert_eq!(
        agent.prompt.text(),
        "newer draft",
        "the composer draft must survive the cancel (no rewind clobber)"
    );
    assert!(
        agent.scrollback.index_of_id(sent_id).is_some(),
        "standard cancel keeps the sent prompt's block (no rewind removal)"
    );
    assert!(
        agent.session.state.is_cancelling(),
        "standard cancel path (TurnCancelling), not the rewind-Idle"
    );
}

#[test]
fn entry_title_strips_skill_xml_from_generated_title() {
    use crate::views::session_title::entry_title;
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    agent.generated_session_title = Some(
        "<command-name>implement</command-name>\n\
             <command-message>/implement</command-message>\n\
             <command-args>fix the rendering bug</command-args>"
            .into(),
    );
    let title = entry_title(&app.agents[&AgentId(0)]);
    assert_eq!(title, "/implement fix the rendering bug");
}

#[test]
fn entry_title_strips_skill_xml_from_first_prompt() {
    use crate::scrollback::block::RenderBlock;
    use crate::views::session_title::entry_title;
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    agent.scrollback.push_block(RenderBlock::user_prompt(
        "<command-name>deploy</command-name>\n\
             <command-message>/deploy</command-message>",
    ));
    let title = entry_title(&app.agents[&AgentId(0)]);
    assert_eq!(title, "/deploy");
}

#[test]
fn prompt_history_loaded_sanitizes_skill_xml() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);

    let prompts = vec![
        "<command-name>review</command-name>\n\
             <command-message>/review</command-message>\n\
             <command-args>198653</command-args>"
            .into(),
        "plain prompt".into(),
        "<command-name>deploy</command-name>".into(),
    ];

    dispatch(
        Action::TaskComplete(TaskResult::PromptHistoryLoaded {
            agent_id: id,
            prompts,
        }),
        &mut app,
    );

    let history = &app.agents[&id].session.prompt_history;
    assert_eq!(history[0], "/review 198653");
    assert_eq!(history[1], "plain prompt");
    assert_eq!(history[2], "/deploy");
}

#[test]
fn bg_task_killed_already_exited_clears_pending_kill_on_inactive_agent() {
    let mut app = two_agent_app_with_bg_task();
    // Agent 1 has task-B-1 with pending_kill=true, active view is agent 0

    dispatch(
        Action::TaskComplete(TaskResult::BgTaskKilled {
            session_id: "sess-B".into(),
            task_id: "task-B-1".into(),
            outcome: Some(tools::types::KillOutcome::AlreadyExited),
        }),
        &mut app,
    );

    let task = &app.agents[&AgentId(1)].session.bg_tasks["task-B-1"];
    assert!(!task.pending_kill);
    assert!(task.kill_requested_at.is_none());
}

#[test]
fn bg_task_killed_not_found_removes_task_from_inactive_agent() {
    let mut app = two_agent_app_with_bg_task();

    dispatch(
        Action::TaskComplete(TaskResult::BgTaskKilled {
            session_id: "sess-B".into(),
            task_id: "task-B-1".into(),
            outcome: Some(tools::types::KillOutcome::NotFound),
        }),
        &mut app,
    );

    assert!(
        !app.agents[&AgentId(1)]
            .session
            .bg_tasks
            .contains_key("task-B-1")
    );
}

/// Resume regression: a stale row restored by replay keeps a
/// running "Task started" scrollback entry. When the ✗ kill resolves
/// `not_found`, the entry must be finished alongside the row removal so
/// the started block doesn't keep its running accent forever.
#[test]
fn bg_task_killed_not_found_finishes_scrollback_entry() {
    let mut app = two_agent_app_with_bg_task();
    {
        let agent1 = app.agents.get_mut(&AgentId(1)).unwrap();
        let eid = agent1.scrollback.push_block(RenderBlock::BgTask(
            crate::scrollback::blocks::BgTaskBlock::started("sleep 99", "task-B-1"),
        ));
        agent1.scrollback.set_last_running(true);
        agent1
            .session
            .bg_tasks
            .get_mut("task-B-1")
            .unwrap()
            .scrollback_entry_id = Some(eid);
        assert!(agent1.scrollback.needs_animation());
    }

    dispatch(
        Action::TaskComplete(TaskResult::BgTaskKilled {
            session_id: "sess-B".into(),
            task_id: "task-B-1".into(),
            outcome: Some(tools::types::KillOutcome::NotFound),
        }),
        &mut app,
    );

    let agent1 = &app.agents[&AgentId(1)];
    assert!(!agent1.session.bg_tasks.contains_key("task-B-1"));
    assert!(
        !agent1.scrollback.needs_animation(),
        "started entry must be finished when the stale row is removed"
    );
}

/// `outcome: None` (error envelope / unparseable payload) clears the
/// pending state so the user can retry, and keeps the row.
#[test]
fn bg_task_killed_missing_outcome_clears_pending_kill() {
    let mut app = two_agent_app_with_bg_task();

    dispatch(
        Action::TaskComplete(TaskResult::BgTaskKilled {
            session_id: "sess-B".into(),
            task_id: "task-B-1".into(),
            outcome: None,
        }),
        &mut app,
    );

    let task = &app.agents[&AgentId(1)].session.bg_tasks["task-B-1"];
    assert!(!task.pending_kill);
    assert!(task.kill_requested_at.is_none());
}

#[test]
fn bg_task_killed_keeps_pending_kill_on_killed_outcome() {
    let mut app = two_agent_app_with_bg_task();

    dispatch(
        Action::TaskComplete(TaskResult::BgTaskKilled {
            session_id: "sess-B".into(),
            task_id: "task-B-1".into(),
            outcome: Some(tools::types::KillOutcome::Killed),
        }),
        &mut app,
    );

    // "killed" means signal sent, wait for task_completed — pending_kill stays
    let task = &app.agents[&AgentId(1)].session.bg_tasks["task-B-1"];
    assert!(task.pending_kill);
}

#[test]
fn bg_task_kill_failed_clears_pending_kill_on_inactive_agent() {
    let mut app = two_agent_app_with_bg_task();

    dispatch(
        Action::TaskComplete(TaskResult::BgTaskKillFailed {
            session_id: "sess-B".into(),
            task_id: "task-B-1".into(),
            error: "connection lost".into(),
        }),
        &mut app,
    );

    let task = &app.agents[&AgentId(1)].session.bg_tasks["task-B-1"];
    assert!(!task.pending_kill);
    assert!(task.kill_requested_at.is_none());
}

/// build_rows handles many subagents (placeholder).
#[test]
fn build_rows_collapses_many_subagents() {
    use crate::views::dashboard::build_rows;
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    // Insert 9 subagents.
    for i in 0..9 {
        let info = make_test_subagent(&format!("c{i}"), &format!("sa{i}"));
        agent
            .session
            .subagent_sessions
            .insert(info.child_session_id.to_string(), info);
    }
    let rows = build_rows(
        &app.agents,
        &std::collections::BTreeSet::new(),
        &[],
        None,
        crate::views::dashboard::Grouping::State,
        &crate::views::dashboard::Filter::None,
        None,
    );
    // 1 parent + 8 subagents + 1 placeholder = 10.
    assert_eq!(rows.len(), 10);
    assert!(rows.last().unwrap().is_more_placeholder);
    assert_eq!(rows.last().unwrap().more_count, 1);
}

/// Pin the threshold neighbour just BELOW the
/// `MAX_VISIBLE_SUBAGENTS = 8` cap. 7 subagents fit without a
/// placeholder.
#[test]
fn build_rows_seven_subagents_no_placeholder() {
    use crate::views::dashboard::build_rows;
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    for i in 0..7 {
        let info = make_test_subagent(&format!("c{i}"), &format!("sa{i}"));
        agent
            .session
            .subagent_sessions
            .insert(info.child_session_id.to_string(), info);
    }
    let rows = build_rows(
        &app.agents,
        &std::collections::BTreeSet::new(),
        &[],
        None,
        crate::views::dashboard::Grouping::State,
        &crate::views::dashboard::Filter::None,
        None,
    );
    // 1 parent + 7 subagents + 0 placeholder = 8.
    assert_eq!(rows.len(), 8);
    assert!(!rows.last().unwrap().is_more_placeholder);
}

/// At the threshold (exactly 8), no placeholder.
#[test]
fn build_rows_eight_subagents_no_placeholder() {
    use crate::views::dashboard::build_rows;
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    for i in 0..8 {
        let info = make_test_subagent(&format!("c{i}"), &format!("sa{i}"));
        agent
            .session
            .subagent_sessions
            .insert(info.child_session_id.to_string(), info);
    }
    let rows = build_rows(
        &app.agents,
        &std::collections::BTreeSet::new(),
        &[],
        None,
        crate::views::dashboard::Grouping::State,
        &crate::views::dashboard::Filter::None,
        None,
    );
    // 1 parent + 8 subagents + 0 placeholder = 9.
    assert_eq!(rows.len(), 9);
    assert!(!rows.last().unwrap().is_more_placeholder);
}

/// Well over the threshold (16), placeholder counts
/// the trailing 8 hidden rows.
#[test]
fn build_rows_sixteen_subagents_placeholder_counts_remainder() {
    use crate::views::dashboard::build_rows;
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    for i in 0..16 {
        let info = make_test_subagent(&format!("c{i}"), &format!("sa{i}"));
        agent
            .session
            .subagent_sessions
            .insert(info.child_session_id.to_string(), info);
    }
    let rows = build_rows(
        &app.agents,
        &std::collections::BTreeSet::new(),
        &[],
        None,
        crate::views::dashboard::Grouping::State,
        &crate::views::dashboard::Filter::None,
        None,
    );
    // 1 parent + 8 subagents + 1 placeholder = 10.
    assert_eq!(rows.len(), 10);
    assert!(rows.last().unwrap().is_more_placeholder);
    // 16 total - 8 shown = 8 hidden.
    assert_eq!(rows.last().unwrap().more_count, 8);
}

/// The live dashboard builder (`build_rows_with_roster`, used by both
/// rendering and keyboard navigation) hides subagents: only the parent
/// row is listed. The full-tree `build_rows` still emits them.
#[test]
fn build_rows_with_roster_hides_subagent_rows() {
    use crate::views::dashboard::{build_rows, build_rows_with_roster};
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    for i in 0..3 {
        let info = make_test_subagent(&format!("c{i}"), &format!("sa{i}"));
        agent
            .session
            .subagent_sessions
            .insert(info.child_session_id.to_string(), info);
    }
    let live = build_rows_with_roster(
        &app.agents,
        &std::collections::BTreeSet::new(),
        &[],
        None,
        crate::views::dashboard::Grouping::State,
        &crate::views::dashboard::Filter::None,
        None,
        &[],
    );
    assert_eq!(live.len(), 1, "only the parent row shows in the dashboard");
    assert!(
        live.iter().all(|r| r.indent == 0),
        "no nested subagent rows in the live dashboard"
    );
    // `build_rows` keeps the full tree (1 parent + 3 subagents).
    let full = build_rows(
        &app.agents,
        &std::collections::BTreeSet::new(),
        &[],
        None,
        crate::views::dashboard::Grouping::State,
        &crate::views::dashboard::Filter::None,
        None,
    );
    assert_eq!(full.len(), 4, "build_rows still emits subagent rows");
    assert!(full.iter().any(|r| r.indent == 1));
}

/// Subagent labels also sanitize ANSI escapes from the agent type.
#[test]
fn subagent_label_strips_control_characters() {
    use crate::views::dashboard::build_rows;
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    let mut info = make_test_subagent("child-evil", "sa-evil");
    info.subagent_type = Arc::from("a\x1b[31mevil\x1b[0m");
    agent
        .session
        .subagent_sessions
        .insert(info.child_session_id.to_string(), info);
    let rows = build_rows(
        &app.agents,
        &std::collections::BTreeSet::new(),
        &[],
        None,
        crate::views::dashboard::Grouping::State,
        &crate::views::dashboard::Filter::None,
        None,
    );
    let sub = rows
        .iter()
        .find(|r| r.indent > 0)
        .expect("subagent row expected");
    assert!(
        !sub.label.contains('\x1b'),
        "subagent label must not retain \\x1b: {:?}",
        sub.label
    );
    // Visible characters survive.
    assert!(
        sub.label.contains("evil"),
        "sanitised label should preserve printable characters, got {:?}",
        sub.label
    );
}

/// Sticky must land on parent + subagent and remain on parent after leaving
/// the subagent view (Esc clears `active_subagent` only).
#[test]
fn mouse_reporting_toggle_sticky_survives_subagent_esc_to_parent() {
    let _reset = MouseCaptureTestReset;
    reset_mouse_capture_enabled(true);
    assert!(mouse_capture_is_enabled());
    let mut app = test_app_with_agent();
    let parent_id = AgentId(0);
    let child_sid = "child-mouse-toggle".to_string();

    let child_session = make_test_agent_session(&app, AgentId(1), &child_sid);
    let child = AgentView::new(child_session, ScrollbackState::new());
    {
        let parent = app.agents.get_mut(&parent_id).unwrap();
        parent
            .subagent_views
            .insert(child_sid.clone(), Box::new(child));
        parent.active_subagent = Some(child_sid.clone());
    }
    app.registry = crate::actions::ActionRegistry::defaults();

    // Toggle while subagent is "focused" (active_subagent set).
    let _ = dispatch(Action::ToggleMouseCapture, &mut app);

    let parent = app.agents.get(&parent_id).unwrap();
    assert_eq!(parent.sticky_toast.as_deref(), Some(MOUSE_OFF_STICKY));
    let child = parent.subagent_views.get(&child_sid).unwrap();
    assert_eq!(
        child.sticky_toast.as_deref(),
        Some(MOUSE_OFF_STICKY),
        "child gets sticky recursively even if toast path targeted active view only"
    );

    // Simulate Esc: leave subagent, return to parent agent view.
    app.agents.get_mut(&parent_id).unwrap().active_subagent = None;

    let parent = app.agents.get(&parent_id).unwrap();
    assert_eq!(
        parent.sticky_toast.as_deref(),
        Some(MOUSE_OFF_STICKY),
        "parent keeps sticky after leaving subagent fullscreen"
    );
    assert!(parent.toast.is_none() || parent.sticky_toast.is_some());
}

#[test]
fn missing_session_reloads_the_current_root_once_and_preserves_its_draft() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let prompt_id = "rejected-before-admission";
    let root = app.agents.get_mut(&id).unwrap();
    let sid = root.session.session_id.clone().unwrap();
    let cwd = root.session.cwd.clone();
    root.session.state = AgentState::TurnSubmitting;
    root.session.current_prompt_id = Some(prompt_id.into());
    root.session.in_flight_prompt = Some(crate::app::session::InFlightPrompt {
        prompt_id: Some(prompt_id.into()),
        text: "continue here".into(),
        images: vec![],
        chip_elements: vec![],
        scrollback_entry: crate::scrollback::EntryId::new(1),
        combined_scrollback_entries: vec![],
        admission_resolved: None,
        frozen_skill_selection: None,
        expected_turn_id: None,
    });
    let reject = |sid, pid: &str| {
        Action::TaskComplete(TaskResult::PromptSessionMissing {
            agent_id: id,
            session_id: sid,
            prompt_id: pid.into(),
        })
    };
    assert!(dispatch(reject(sid.clone(), "old"), &mut app).is_empty());
    assert!(dispatch(reject(event_model::SessionId::new("other"), prompt_id), &mut app).is_empty());
    let effects = dispatch(reject(sid.clone(), prompt_id), &mut app);
    let [
        Effect::ResyncSession {
            session_id,
            cwd: load_cwd,
            generation,
            timeout: None,
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("expected one session/load, got {effects:?}");
    };
    assert_eq!(session_id, &sid);
    assert_eq!(load_cwd, &cwd);
    assert_eq!(app.agents[&id].prompt.text(), "continue here");
    assert!(dispatch(reject(sid.clone(), prompt_id), &mut app).is_empty());
    let completed = dispatch(
        Action::TaskComplete(TaskResult::SessionResynced {
            agent_id: id,
            session_id: sid,
            generation: *generation,
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert!(!completed.iter().any(|effect| matches!(
        effect,
        Effect::SendPrompt { .. }
            | Effect::SendPromptBlocks { .. }
            | Effect::SendBashCommand { .. }
    )));
    assert!(app.agents[&id].session_reload.is_none());
    assert_eq!(app.agents[&id].prompt.text(), "continue here");
}

#[test]
fn failed_withdrawal_keeps_the_only_visible_copy_and_the_new_draft() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    dispatch(Action::SendPrompt("keep me".into()), &mut app);
    let effects = dispatch(Action::CancelTurn, &mut app);
    let Effect::CancelTurn {
        session_id,
        rewind_prompt: Some(pid),
        ..
    } = &effects[0]
    else {
        panic!("expected targeted withdrawal");
    };
    let agent = app.agents.get_mut(&id).unwrap();
    assert!(agent.prompt.text().is_empty());
    assert_eq!(agent.scrollback.len(), 1);
    agent.prompt.set_text("newer");
    dispatch(
        Action::TaskComplete(TaskResult::PromptWithdrawalComplete {
            session_id: session_id.clone(),
            prompt_id: pid.clone(),
            result: Err("branch changed".into()),
            fallback_status: Some(grow_runtime::PromptStatusSnapshot::Running { turn_start_ms: 1 }),
        }),
        &mut app,
    );
    let agent = &app.agents[&id];
    assert_eq!(agent.prompt.text(), "newer");
    assert_eq!(agent.scrollback.len(), 1);
    assert!(!agent.session.is_withdrawing_prompt());
    assert!(
        agent
            .toast
            .as_ref()
            .unwrap()
            .0
            .message
            .contains("branch changed")
    );
}

#[test]
fn streamed_text_and_reasoning_end_pristine_withdrawal() {
    use grow_runtime::{RuntimeEvent, RuntimeEventEnvelope};
    for event in [
        RuntimeEvent::TextDelta {
            conversation_id: "main".into(),
            turn_id: "streaming".into(),
            request_ref: None,
            attempt: None,
            delta: "partial".into(),
        },
        RuntimeEvent::ReasoningDelta {
            conversation_id: "main".into(),
            turn_id: "streaming".into(),
            request_ref: None,
            attempt: None,
            delta: "thinking".into(),
        },
    ] {
        let mut app = test_app_with_agent();
        let id = AgentId(0);
        dispatch(Action::SendPrompt("question".into()), &mut app);
        let sid = app.agents[&id].session.session_id.clone().unwrap();
        crate::app::runtime_handler::handle_runtime_event(
            RuntimeEventEnvelope::session(sid.0.to_string(), event),
            &mut app,
        );
        let cancel = dispatch(Action::CancelTurn, &mut app);
        assert!(matches!(
            cancel.as_slice(),
            [Effect::CancelTurn {
                rewind_prompt: None,
                ..
            }]
        ));
        assert!(app.agents[&id].prompt.text().is_empty());
        assert!(app.agents[&id].scrollback.len() >= 2);
    }
}
