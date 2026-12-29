//! Turn cancellation, task/subagent kills, and prompt-admission recovery.

use super::ctx::find_agent_by_session_id;
use super::permissions::drain_root_permission_queue;
use crate::app::actions::Effect;
use crate::app::agent_view::ActivePane;
use crate::app::root::{ActiveView, AppView};
use crate::app::session::InterruptIntent;
use crate::views::modal::GoalInterruptChoice;
use std::time::Instant;

/// Map `[ui].cancel_subagents_on_turn_cancel` / in-memory agent preference to
/// `cancel_subagents` for the cancel wire payload. `None` means prompt.
fn effective_cancel_subagents_preference(
    agent_pref: Option<bool>,
    ui: &client_support::ui_config::UiConfig,
) -> Option<bool> {
    agent_pref.or(match ui.cancel_subagents_on_turn_cancel.as_deref() {
        Some("always_stop") => Some(true),
        Some("always_continue") => Some(false),
        _ => None,
    })
}

fn cancel_subagents_pref_canonical(stop: bool) -> &'static str {
    if stop {
        "always_stop"
    } else {
        "always_continue"
    }
}

fn cancel_subagents_pref_canonical_from_ui(ui: &client_support::ui_config::UiConfig) -> &'static str {
    match ui.cancel_subagents_on_turn_cancel.as_deref() {
        Some("always_stop") => "always_stop",
        Some("always_continue") => "always_continue",
        _ => "ask",
    }
}

/// Apply a global always-stop / always-continue preference to every agent and
/// `app.current_ui` (in-memory only; caller emits `Effect::PersistSetting`).
pub(super) fn apply_cancel_subagents_preference_global(app: &mut AppView, stop: bool) {
    let canonical = cancel_subagents_pref_canonical(stop);
    app.current_ui.cancel_subagents_on_turn_cancel = Some(canonical.to_string());
    for agent in app.agents.values_mut() {
        agent.cancel_subagents_preference = Some(stop);
    }
}

pub(super) fn dispatch_cancel_turn(app: &mut AppView) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let ui_pref = effective_cancel_subagents_preference(None, &app.current_ui);

    // Scoped agent borrow: extract decisions, then release before `do_cancel_turn`.
    let preferred_cancel_subagents = {
        let Some(agent) = app.agents.get_mut(&id) else {
            return vec![];
        };
        let resolved_pref = agent.cancel_subagents_preference.or(ui_pref);
        // Retry path: a cancel was already sent (`TurnCancelling`) but the turn
        // never resolved — the `session/cancel` notification or the turn-end
        // response may have been lost in transit. Re-send instead of silently
        // no-opping (cancel is idempotent on the agent), so Ctrl+C / palette
        // CancelTurn is never a dead key on a stuck "Cancelling…" spinner.
        // Skips the subagent panel — that
        // choice was already made (or defaulted) on the first cancel.
        if agent.session.state.is_cancelling() {
            let Some(session_id) = agent.session.session_id.clone() else {
                return vec![];
            };
            crate::unified_log::info(
                "cancel.retry",
                Some(&session_id.0),
                Some(serde_json::json!({
                    "current_prompt_id": agent.session.current_prompt_id,
                })),
            );
            return vec![Effect::CancelTurn {
                agent_id: id,
                session_id,
                binding_epoch: agent.session_binding_epoch,
                prompt_id: agent.session.current_prompt_id.clone(),
                // Replay the exact original intent (pause_goal AND
                // cancel_subagents); without a stashed intent fall back to the
                // resolved non-Goal cancel preference.
                cancel_subagents: agent
                    .last_interrupt
                    .map_or(resolved_pref.unwrap_or(true), |i| i.cancel_subagents),
                pause_goal: agent.last_interrupt.as_ref().is_some_and(|i| i.pause_goal),
                // A fresh gesture (e.g. a second Ctrl+C on a stuck spinner) re-set
                // the hint; consume it so the re-sent cancel still carries the trigger.
                trigger: agent.cancel_trigger_hint.take(),
                // Retry cancel of a stuck turn — no local prompt rewind here.
                rewind_prompt: None,
            }];
        }
        // Goal interrupt: while the Goal is Active, an interrupt gesture ALWAYS
        // opens the Goal panel — never a silent default, and the non-Goal
        // `cancel_subagents_on_turn_cancel` preference is ignored (product
        // decision: Goal interrupts always ask). The panel covers both "a turn
        // is running" (Full: pause / stop turn / stop turn+subagents) and "no
        // turn" (gap / verifying / planning: pause only) — never pretends to
        // cancel a turn that is not running.
        if agent
            .session
            .goal_state
            .as_ref()
            .is_some_and(|g| matches!(g.status, crate::app::session::GoalDisplayStatus::Active))
        {
            if agent.goal_interrupt_view.is_some() {
                return vec![];
            }
            let has_turn =
                agent.session.state.is_turn_running() || agent.session.state.is_compact_running();
            let running_subagents = agent
                .session
                .subagent_sessions
                .values()
                .filter(|s| s.is_running())
                .count()
                > 0;
            agent.goal_interrupt_view = Some(crate::views::modal::GoalInterruptViewState {
                active_idx: 0,
                choices: if has_turn {
                    crate::views::modal::GoalInterruptChoice::for_active_turn(running_subagents)
                } else {
                    crate::views::modal::GoalInterruptChoice::pause_only()
                },
            });
            // Default focus to the picker (mirrors the non-Goal panel).
            if agent.active_pane == ActivePane::Scrollback {
                agent.active_pane = ActivePane::Prompt;
            }
            return vec![];
        }
        if !agent.session.state.is_turn_running() && !agent.session.state.is_compact_running() {
            return vec![];
        }
        if agent.session.state.is_compact_running() {
            // No subagent picker for `/compact` — just stop the generation.
            resolved_pref.or(Some(true))
        } else if let Some(stop) = resolved_pref {
            Some(stop)
        } else {
            // Check all running subagents, not just those from the current turn.
            // This is broader than the old TUI (which filtered by parent_prompt_id),
            // but intentional: subagents kept alive from a previous cancel should
            // still prompt the user on the next cancel.
            let running_count = agent
                .session
                .subagent_sessions
                .values()
                .filter(|s| s.is_running())
                .count();
            if running_count > 0 && agent.cancel_turn_view.is_none() {
                agent.cancel_turn_view = Some(crate::views::modal::CancelTurnViewState {
                    active_idx: 0,
                    running_count,
                });
                // Default focus to the picker so keyboard up/down navigates options
                // immediately. Without this, if the user triggered cancel while the
                // scrollback pane was focused (e.g. browsing history), the modal
                // would open but keystrokes would still go to scrollback — the
                // picker was only reachable via mouse hover/click.
                if agent.active_pane == ActivePane::Scrollback {
                    agent.active_pane = ActivePane::Prompt;
                }
                return vec![];
            }
            None
        }
    };

    do_cancel_turn(app, preferred_cancel_subagents.unwrap_or(true))
}

pub(super) fn dispatch_cancel_turn_choice(
    app: &mut AppView,
    choice: crate::views::modal::CancelTurnChoice,
) -> Vec<Effect> {
    use crate::views::modal::CancelTurnChoice;
    let cancel_subagents = matches!(
        choice,
        CancelTurnChoice::StopRunning | CancelTurnChoice::AlwaysStop
    );

    if let ActiveView::Agent(id) = app.active_view
        && let Some(agent) = app.agents.get_mut(&id)
    {
        agent.cancel_turn_view = None;
        agent.cancel_turn_buttons.clear();
    }

    let mut effects = Vec::new();
    match choice {
        CancelTurnChoice::AlwaysStop | CancelTurnChoice::AlwaysContinue => {
            let stop = matches!(choice, CancelTurnChoice::AlwaysStop);
            let prev_canonical = cancel_subagents_pref_canonical_from_ui(&app.current_ui);
            let new_canonical = cancel_subagents_pref_canonical(stop);
            apply_cancel_subagents_preference_global(app, stop);
            if prev_canonical != new_canonical {
                tracing::info!(
                    target: "settings",
                    key = "cancel_subagents_on_turn_cancel",
                    value = new_canonical,
                    "setting changed",
                );
                effects.push(Effect::PersistSetting {
                    key: "cancel_subagents_on_turn_cancel",
                    value: crate::settings::SettingValue::Enum(new_canonical),
                    rollback_value: crate::settings::SettingValue::Enum(prev_canonical),
                });
            }
        }
        // One-shot choices: apply only to this cancel; global/session pref unchanged.
        CancelTurnChoice::StopRunning | CancelTurnChoice::ContinueToRun => {}
    }

    effects.extend(do_cancel_turn(app, cancel_subagents));
    effects
}

/// Submit an explicit Goal-interrupt choice. Maps the three axes
/// {pause goal, cancel turn, stop subagents} onto the cancel pipeline; with
/// no active turn the "Pause goal" choice routes through the `/goal pause`
/// command plane instead of a fake turn-cancel.
pub(super) fn dispatch_goal_interrupt_choice(
    app: &mut AppView,
    choice: GoalInterruptChoice,
) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let mut effects = Vec::new();
    if let Some(agent) = app.agents.get_mut(&id) {
        agent.goal_interrupt_view = None;
        agent.goal_interrupt_buttons.clear();
    }
    let has_turn = app
        .agents
        .get(&id)
        .is_some_and(|a| a.session.state.is_turn_running() || a.session.state.is_compact_running());
    match choice {
        GoalInterruptChoice::PauseGoal => {
            if has_turn {
                if let Some(agent) = app.agents.get_mut(&id) {
                    agent.last_interrupt = Some(InterruptIntent {
                        pause_goal: true,
                        cancel_subagents: false,
                    });
                }
                effects.extend(do_cancel_turn_with_pause(app, false, true));
            } else if let Some(agent) = app.agents.get_mut(&id)
                && let Some(session_id) = agent.session.session_id.clone()
            {
                // No turn to cancel: `/goal pause` handles the no-turn case
                // (pause the Goal, keep subagents). Same G/T/S semantics as
                // the with-turn path.
                effects.push(Effect::ExecuteSlashCommand {
                    agent_id: id,
                    session_id,
                    request: crate::slash::HostCommandRequest::new(
                        "/goal pause",
                        "Pause the active Goal",
                    ),
                });
            }
        }
        GoalInterruptChoice::StopTurnOnly => {
            if let Some(agent) = app.agents.get_mut(&id) {
                agent.last_interrupt = Some(InterruptIntent {
                    pause_goal: false,
                    cancel_subagents: false,
                });
            }
            effects.extend(do_cancel_turn_with_pause(app, false, false));
        }
        GoalInterruptChoice::StopTurnAndSubagents => {
            if let Some(agent) = app.agents.get_mut(&id) {
                agent.last_interrupt = Some(InterruptIntent {
                    pause_goal: false,
                    cancel_subagents: true,
                });
            }
            effects.extend(do_cancel_turn_with_pause(app, true, false));
        }
    }
    effects
}

pub(super) fn do_cancel_turn(app: &mut AppView, cancel_subagents: bool) -> Vec<Effect> {
    do_cancel_turn_with_pause(app, cancel_subagents, false)
}

/// [`do_cancel_turn`] plus the explicit "pause the Goal" intent. Only the
/// Goal panel's "Pause goal" choice passes `pause_goal: true`; every other
/// caller keeps the Goal untouched.
pub(super) fn do_cancel_turn_with_pause(
    app: &mut AppView,
    cancel_subagents: bool,
    pause_goal: bool,
) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    if agent.session.state.is_compact_running() {
        agent.session.cancel_compact_command();
        agent.cancel_turn_view = None;
        agent.cancel_turn_buttons.clear();
        drain_root_permission_queue(agent);
        let Some(session_id) = agent.session.session_id.clone() else {
            return vec![];
        };
        return vec![Effect::CancelTurn {
            agent_id: id,
            session_id,
            binding_epoch: agent.session_binding_epoch,
            prompt_id: None,
            cancel_subagents,
            pause_goal,
            trigger: agent.cancel_trigger_hint.take(),
            rewind_prompt: None,
        }];
    }
    if !agent.session.state.is_turn_running() {
        return vec![];
    }
    // An eligible stash belongs to this prompt and has not already been
    // committed to a terminal's native scrollback. Keep it until Solaris
    // acknowledges withdrawal, so a resend cannot race the old turn.
    let can_restore_current_prompt =
        agent
            .session
            .in_flight_prompt
            .as_ref()
            .is_some_and(|stashed| {
                stashed.prompt_id.is_some()
                    && stashed.prompt_id == agent.session.current_prompt_id
                    && !agent.scrollback.is_committed(stashed.scrollback_entry)
            });
    // The rewind REPLACES the composer with the stashed in-flight prompt.
    // Esc (and the mouse stop / palette cancel) fire with the draft intact —
    // unlike keyboard Ctrl+C, which only cancels on an empty prompt — so a
    // non-empty composer holds a NEWER draft the rewind would clobber.
    // Trigger-agnostic on purpose: fall back to the standard cancel.
    let composer_has_draft = !agent.prompt.text().is_empty() || !agent.prompt.images.is_empty();
    let rewinding = agent.session.server_queue.is_empty()
        && app.cancel_rewind_enabled
        && can_restore_current_prompt
        && agent.session.pending_prompts.is_empty()
        && !composer_has_draft;
    let prompt_id = agent.session.current_prompt_id.clone();
    let binding_epoch = agent.session_binding_epoch;
    let rewind_prompt = if rewinding && !pause_goal {
        prompt_id.clone()
    } else {
        agent.session.in_flight_prompt = None;
        None
    };
    agent.session.cancel_turn(&mut agent.scrollback);
    agent.cancel_turn_view = None;
    agent.cancel_turn_buttons.clear();
    drain_root_permission_queue(agent);
    if let Some(mut pav) = agent.plan_approval_view.take() {
        pav.close_stale_waiter();
        agent.plan_next_comment_id = pav.next_comment_id;
        agent.prompt.restore(pav.stashed_prompt);
        agent.line_viewer = None;
    }

    let Some(session_id) = agent.session.session_id.clone() else {
        return vec![];
    };

    // Server-authoritative queue: the agent owns the drain. On an interactive
    // cancel we only tear down the running turn and let the agent promote the
    // FRONT queued prompt as the next turn.
    vec![Effect::CancelTurn {
        agent_id: id,
        session_id,
        binding_epoch,
        prompt_id,
        cancel_subagents,
        pause_goal,
        // Consume the gesture hint set by the key/mouse handler (persists
        // through the subagent picker until this final build). `None` for
        // non-gesture callers.
        trigger: agent.cancel_trigger_hint.take(),
        rewind_prompt,
    }]
}

/// The cancellation terminal and the command acknowledgement arrive on
/// different channels. Only the acknowledgement proves the branch changed.
pub(super) fn finish_prompt_withdrawal(
    app: &mut AppView,
    session_id: &str,
    prompt_id: &str,
    result: Result<String, String>,
    fallback_status: Option<grow_runtime::PromptStatusSnapshot>,
) {
    let Some(agent_id) = app.agents.iter().find_map(|(&id, agent)| {
        agent
            .session
            .session_id
            .as_ref()
            .is_some_and(|sid| sid.0.as_ref() == session_id)
            .then_some(id)
    }) else {
        return;
    };
    let is_active = app.active_view == ActiveView::Agent(agent_id);
    let outcome = {
        let Some(agent) = app.agents.get_mut(&agent_id) else {
            return;
        };
        if !agent.session.is_withdrawing_prompt()
            || agent.session.current_prompt_id.as_deref() != Some(prompt_id)
        {
            return;
        }
        let Some(stashed) = agent.session.in_flight_prompt.take() else {
            return;
        };
        match result {
            Ok(turn_id) => {
                agent.note_rewound_prompt(prompt_id);
                agent.note_rewound_prompt(&turn_id);
                for id in stashed.combined_scrollback_entries {
                    agent.scrollback.remove_entry(id);
                }
                agent.scrollback.remove_entry(stashed.scrollback_entry);
                if agent.prompt.text().is_empty() && agent.prompt.images.is_empty() {
                    agent.prompt.set_text(&stashed.text);
                    agent.prompt.restore_chip_elements(&stashed.chip_elements);
                    agent.prompt.set_images(stashed.images);
                    agent.prompt.set_cursor(stashed.text.len());
                }
                agent.session.finish_turn(&mut agent.scrollback);
                agent.mark_turn_finished();
                agent.session.activity_started_at = None;
                agent.session.last_activity = None;
                agent.rewind_points = None;
                None
            }
            Err(error) => {
                agent.show_toast(&format!("Could not withdraw prompt: {error}"));
                // Reconcile deterministically from the runtime's authoritative
                // post-withdrawal status (no polling watchdog needed).
                match fallback_status {
                    Some(grow_runtime::PromptStatusSnapshot::Running { .. }) => {
                        agent.session.state = crate::app::session::AgentState::TurnRunning;
                        None
                    }
                    Some(grow_runtime::PromptStatusSnapshot::Queued { .. }) => {
                        agent.session.state = crate::app::session::AgentState::Idle;
                        agent.session.current_prompt_id = None;
                        agent.session.active_runtime_turn_id = None;
                        agent.mark_turn_finished();
                        None
                    }
                    Some(grow_runtime::PromptStatusSnapshot::Terminal {
                        stop_reason,
                        agent_result,
                    }) => Some(agent.finalize_turn_from_durable_terminal(
                        prompt_id,
                        Some(&stop_reason),
                        agent_result.as_deref(),
                    )),
                    Some(grow_runtime::PromptStatusSnapshot::Absent) | None => Some(
                        agent.finalize_turn_from_durable_terminal(
                            prompt_id,
                            Some("cancelled"),
                            None,
                        ),
                    ),
                }
            }
        }
    };
    if let Some(outcome) = outcome {
        app.apply_terminal_outcome(outcome, agent_id, is_active);
    }
}

pub(super) fn dispatch_cancel_scheduled_task(app: &mut AppView, task_id: String) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        return vec![];
    };

    // Remove from local state immediately (optimistic).
    agent.session.scheduled_tasks.remove(&task_id);

    vec![Effect::DeleteScheduledTask {
        session_id,
        task_id,
    }]
}

pub(super) fn dispatch_kill_bg_task(app: &mut AppView, task_id: String) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        return vec![];
    };

    // Mark as pending_kill for UI feedback
    if let Some(task) = agent.session.bg_tasks.get_mut(&task_id) {
        task.pending_kill = true;
        task.kill_requested_at = Some(Instant::now());
    }

    vec![Effect::KillBgTask {
        session_id,
        task_id,
    }]
}

pub(super) fn dispatch_kill_subagent(app: &mut AppView, subagent_id: String) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        return vec![];
    };

    // Mark as pending_kill for UI feedback
    for info in agent.session.subagent_sessions.values_mut() {
        if info.subagent_id.as_ref() == subagent_id {
            info.pending_kill = true;
            info.kill_requested_at = Some(Instant::now());
        }
    }

    vec![Effect::KillSubagent {
        session_id,
        subagent_id,
    }]
}

pub(super) fn dispatch_steer_subagent(
    app: &mut AppView,
    subagent_id: String,
    message: String,
) -> Vec<Effect> {
    let ActiveView::Agent(agent_id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&agent_id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        return vec![];
    };
    vec![Effect::SteerSubagent {
        agent_id,
        session_id,
        subagent_id,
        message,
    }]
}

pub(super) fn dispatch_demote_to_background(app: &mut AppView) -> Vec<Effect> {
    app.show_toast("Tools already run asynchronously under Solaris Async ReAct.");
    vec![]
}

// TaskResult handlers.

pub(super) fn handle_bg_task_killed(
    app: &mut AppView,
    session_id: String,
    task_id: String,
    outcome: Option<tools::types::KillOutcome>,
) -> Vec<Effect> {
    use tools::types::KillOutcome;
    if let Some(agent) = find_agent_by_session_id(&mut app.agents, &session_id) {
        match outcome {
            Some(KillOutcome::Killed) => {
                // Stay in pending_kill state — task_completed notification
                // will arrive and clear it.
                tracing::info!(task_id = %task_id, "Kill signal sent");
            }
            Some(KillOutcome::AlreadyExited) => {
                if let Some(task) = agent.session.bg_tasks.get_mut(&task_id) {
                    task.pending_kill = false;
                    task.kill_requested_at = None;
                }
            }
            Some(KillOutcome::NotFound) => {
                // Stale row (e.g. restored from a resume replay but the
                // process belongs to a previous session lifetime): the
                // agent has nothing to kill, so drop the row and finish
                // its "Task started" scrollback entry (stops the
                // running accent that the replay restore turned on).
                tracing::info!(task_id = %task_id, "Task not found, removing");
                if let Some(task) = agent.session.bg_tasks.remove(&task_id)
                    && let Some(entry_id) = task.scrollback_entry_id
                {
                    agent.scrollback.finish_running(entry_id);
                }
            }
            None => {
                // Error envelope or unparseable payload: clear the
                // pending state so the user can retry, keep the row.
                tracing::warn!(task_id = %task_id, "Kill outcome missing or unparseable");
                if let Some(task) = agent.session.bg_tasks.get_mut(&task_id) {
                    task.pending_kill = false;
                    task.kill_requested_at = None;
                }
            }
        }
    }
    vec![]
}
