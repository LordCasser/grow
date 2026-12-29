//! Conversation rewind dispatchers and prompt-entry lookup helpers.

use crate::app::actions::Effect;
use crate::app::root::{ActiveView, AppView};
use crate::app::session::AgentId;
use crate::event_model;
use crate::scrollback::block::RenderBlock;
use crate::scrollback::state::ScrollbackState;
use crate::views::prompt_widget::{PromptWidget, StashedPrompt};

/// User prompt that participates in the shell's prompt numbering.
/// Interjections render as user prompts but the shell never numbers them,
/// so counting them would skew the positional prompt↔entry mapping.
fn is_indexed_user_prompt(block: &RenderBlock) -> bool {
    matches!(block, RenderBlock::UserPrompt(b) if !b.is_interjection && b.delegated_from.is_none())
}

fn stash_prompt(prompt: &mut PromptWidget) -> Option<StashedPrompt> {
    if prompt.text().is_empty() {
        None
    } else {
        Some(prompt.stash())
    }
}

pub(in crate::app) fn shell_prompt_index_at(
    scrollback: &ScrollbackState,
    entry_idx: usize,
) -> Option<usize> {
    for idx in (0..=entry_idx).rev() {
        if let Some(e) = scrollback.get(idx)
            && let RenderBlock::UserPrompt(ref block) = e.block
        {
            if block.is_interjection {
                continue;
            }
            if let Some(pi) = block.prompt_index {
                return Some(pi);
            }
            let count = (0..=idx)
                .filter(|&i| {
                    scrollback
                        .get(i)
                        .is_some_and(|e2| is_indexed_user_prompt(&e2.block))
                })
                .count();
            return if count > 0 { Some(count - 1) } else { None };
        }
    }
    None
}

pub(in crate::app) fn find_user_prompt_entry_for_shell_index(
    scrollback: &ScrollbackState,
    target_prompt_index: usize,
) -> Option<usize> {
    for idx in (0..scrollback.len()).rev() {
        if let Some(entry) = scrollback.get(idx)
            && let RenderBlock::UserPrompt(ref block) = entry.block
            && block.prompt_index == Some(target_prompt_index)
        {
            return Some(idx);
        }
    }
    let mut count = 0usize;
    for idx in 0..scrollback.len() {
        if let Some(e) = scrollback.get(idx)
            && is_indexed_user_prompt(&e.block)
        {
            if count == target_prompt_index {
                return Some(idx);
            }
            count += 1;
        }
    }
    None
}

pub(super) fn dispatch_rewind(app: &mut AppView) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        app.show_toast("No active session");
        return vec![];
    };

    agent.dismiss_jump_picker();

    let selected_idx = agent.scrollback.selected();
    let selected_shell_idx =
        selected_idx.and_then(|idx| shell_prompt_index_at(&agent.scrollback, idx));

    if agent.session.state.is_busy() {
        let anchor = agent.scrollback.len().saturating_sub(1);
        let draft = stash_prompt(&mut agent.prompt);
        agent.rewind_state = Some(crate::views::rewind::RewindState::new_cancel_offer(
            anchor,
            draft,
            selected_shell_idx,
        ));
        return vec![];
    }

    let draft = stash_prompt(&mut agent.prompt);
    agent.rewind_state = Some(crate::views::rewind::RewindState {
        phase: crate::views::rewind::RewindPhase::Loading,
        anchor_entry_idx: selected_idx.unwrap_or(0),
        stashed_draft: draft,
        selected_prompt_index: selected_shell_idx,
    });

    vec![Effect::FetchRewindPoints {
        cancel_active: false,
        request_id: begin_rewind_read(agent),
        agent_id: id,
        session_id,
    }]
}

pub(super) fn dispatch_rewind_show_picker(app: &mut AppView) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        app.show_toast("No active session");
        return vec![];
    };

    agent.dismiss_jump_picker();

    if agent.session.state.is_busy() {
        let anchor = agent.scrollback.len().saturating_sub(1);
        let draft = stash_prompt(&mut agent.prompt);
        agent.rewind_state = Some(crate::views::rewind::RewindState::new_cancel_offer(
            anchor, draft, None,
        ));
        return vec![];
    }

    let draft = stash_prompt(&mut agent.prompt);
    agent.rewind_state = Some(crate::views::rewind::RewindState {
        phase: crate::views::rewind::RewindPhase::Loading,
        anchor_entry_idx: 0,
        stashed_draft: draft,
        selected_prompt_index: None,
    });

    vec![Effect::FetchRewindPoints {
        cancel_active: false,
        request_id: begin_rewind_read(agent),
        agent_id: id,
        session_id,
    }]
}

pub(super) fn dispatch_rewind_picker_select(app: &mut AppView, prompt_index: usize) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };

    let anchor = agent.rewind_entry_index(prompt_index);
    if let Some(entry_idx) = anchor {
        agent.scrollback.set_selected(Some(entry_idx));
    }
    let preview = agent
        .rewind_points
        .as_ref()
        .and_then(|pts| pts.iter().find(|p| p.prompt_index == prompt_index))
        .and_then(|p| p.prompt_preview.clone());

    let draft = agent.rewind_state.take().and_then(|s| s.stashed_draft);
    agent.rewind_state = Some(crate::views::rewind::RewindState::new_confirm(
        anchor.unwrap_or(0),
        prompt_index,
        preview,
        agent.inline_edit.is_some(),
        true,
        draft,
    ));
    vec![]
}

pub(super) fn dispatch_rewind_cancel_offer(app: &mut AppView) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        return vec![];
    };

    let anchor = agent
        .rewind_state
        .as_ref()
        .map(|s| s.anchor_entry_idx)
        .unwrap_or(0);
    let selected = agent
        .rewind_state
        .as_ref()
        .and_then(|s| s.selected_prompt_index);
    let draft = agent.rewind_state.take().and_then(|s| s.stashed_draft);
    agent.rewind_state = Some(crate::views::rewind::RewindState {
        phase: crate::views::rewind::RewindPhase::Loading,
        anchor_entry_idx: anchor,
        stashed_draft: draft,
        selected_prompt_index: selected,
    });
    vec![Effect::FetchRewindPoints {
        cancel_active: true,
        request_id: begin_rewind_read(agent),
        agent_id: id,
        session_id,
    }]
}

pub(super) fn dispatch_rewind_confirm(app: &mut AppView, target: usize) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        return vec![];
    };
    let Some(point) = agent
        .rewind_points
        .as_ref()
        .and_then(|points| points.iter().find(|point| point.prompt_index == target))
        .cloned()
    else {
        return dispatch_rewind_dismiss(app);
    };
    let anchor = agent
        .rewind_state
        .as_ref()
        .map(|s| s.anchor_entry_idx)
        .unwrap_or(0);
    let draft = agent.rewind_state.take().and_then(|s| s.stashed_draft);
    agent.rewind_state = Some(crate::views::rewind::RewindState {
        phase: crate::views::rewind::RewindPhase::Executing {
            target_prompt_index: target,
        },
        anchor_entry_idx: anchor,
        stashed_draft: draft,
        selected_prompt_index: None,
    });
    stash_inline_resubmit_if_editing(agent);
    vec![Effect::RewindExecute {
        agent_id: id,
        session_id,
        session_binding_epoch: agent.session_binding_epoch,
        point,
    }]
}

pub(super) fn dispatch_rewind_dismiss(app: &mut AppView) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    agent.rewind_read = None;
    let draft = agent.rewind_state.take().and_then(|s| s.stashed_draft);
    if let Some(d) = draft {
        agent.prompt.restore(d);
    }
    agent.rewind_points = None;
    vec![]
}

pub(super) fn dispatch_rewind_back_to_picker(app: &mut AppView) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(ref points) = agent.rewind_points else {
        return dispatch_rewind_dismiss(app);
    };
    if points.is_empty() {
        return dispatch_rewind_dismiss(app);
    }
    let mut sorted = points.clone();
    sorted.sort_by(|a, b| b.prompt_index.cmp(&a.prompt_index));
    let target = agent.rewind_state.as_ref().and_then(|s| match &s.phase {
        crate::views::rewind::RewindPhase::Confirm {
            target_prompt_index,
            ..
        } => Some(*target_prompt_index),
        _ => s.selected_prompt_index,
    });
    let selected = target
        .and_then(|t| sorted.iter().position(|p| p.prompt_index == t))
        .unwrap_or(0);
    let anchor = sorted
        .get(selected)
        .and_then(|p| agent.rewind_entry_index(p.prompt_index))
        .unwrap_or(0);
    let draft = agent.rewind_state.take().and_then(|s| s.stashed_draft);
    agent.rewind_state = Some(crate::views::rewind::RewindState {
        phase: crate::views::rewind::RewindPhase::Picker {
            points: sorted,
            selected,
        },
        anchor_entry_idx: anchor,
        stashed_draft: draft,
        selected_prompt_index: None,
    });
    agent.scrollback.scroll_to_entry_center(anchor);
    vec![]
}

pub(super) fn dispatch_rewind_dismiss_error(app: &mut AppView) -> Vec<Effect> {
    dispatch_rewind_dismiss(app)
}

fn stash_inline_resubmit_if_editing(agent: &mut crate::app::agent_view::AgentView) {
    if let Some(ref edit) = agent.inline_edit {
        agent.pending_inline_resubmit = Some(edit.textarea.text().trim().to_string());
    }
}

pub(super) fn dispatch_inline_edit_submit(app: &mut AppView) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return vec![];
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return vec![];
    };
    let Some(session_id) = agent.session.session_id.clone() else {
        app.show_toast("No active session");
        return vec![];
    };
    let Some(edit) = agent.inline_edit.as_ref() else {
        return vec![];
    };

    let text = edit.textarea.text().trim().to_string();
    if text.is_empty() || text == edit.original.trim() {
        agent.exit_inline_edit();
        return vec![];
    }

    let target = edit.prompt_index;
    let anchor = agent
        .scrollback
        .index_of_id(edit.entry_id)
        .or_else(|| agent.scrollback.selected())
        .unwrap_or(0);
    let draft = stash_prompt(&mut agent.prompt);

    if agent.session.state.is_busy() {
        agent.rewind_state = Some(crate::views::rewind::RewindState::new_cancel_offer(
            anchor,
            draft,
            Some(target),
        ));
        return vec![];
    }

    agent.rewind_state = Some(crate::views::rewind::RewindState {
        phase: crate::views::rewind::RewindPhase::Loading,
        anchor_entry_idx: anchor,
        stashed_draft: draft,
        selected_prompt_index: Some(target),
    });

    vec![Effect::FetchRewindPoints {
        cancel_active: false,
        request_id: begin_rewind_read(agent),
        agent_id: id,
        session_id,
    }]
}

pub(super) fn dispatch_rewind_success(
    app: &mut AppView,
    agent_id: crate::app::session::AgentId,
    response: crate::views::rewind::RewindResponse,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    let Some(agent) = app.agents.get_mut(&agent_id) else {
        return effects;
    };

    let inline_resubmit = agent.pending_inline_resubmit.take();

    if !response.success {
        let err = response.error.unwrap_or_else(|| "unknown error".into());
        let anchor = agent
            .rewind_state
            .as_ref()
            .map(|s| s.anchor_entry_idx)
            .unwrap_or(0);
        let draft = agent.rewind_state.take().and_then(|s| s.stashed_draft);
        agent.rewind_state = Some(crate::views::rewind::RewindState {
            phase: crate::views::rewind::RewindPhase::Error { message: err },
            anchor_entry_idx: anchor,
            stashed_draft: draft,
            selected_prompt_index: None,
        });
        return vec![];
    }

    if inline_resubmit.is_some() {
        agent.inline_edit = None;
        agent.scrollback.set_inline_edit_height(None);
    }

    let stashed_draft = agent.rewind_state.take().and_then(|s| s.stashed_draft);
    agent.session.server_queue.clear();
    agent.sync_queue_pane();
    let latest = response.history.latest_index;
    if app.screen_mode.is_minimal() {
        // Committed native terminal lines cannot be reprinted. Retain the
        // existing prefix in memory and mark the boundary below.
        let anchor = agent
            .rewind_entry_index(response.target_prompt_index)
            .unwrap_or(0);
        drop(agent.scrollback.remove_from(anchor));
        agent.retire_history_window();
        agent.update_history_meta(response.history);
    } else {
        agent.scrollback.clear();
        agent.arm_history_load_with_meta(response.history);
        if let Some(index) = latest {
            // Pin the upper bound before inline resubmission can add a live tail.
            agent.request_history_page(
                grow_runtime::HistoryPageQuery::Before {
                    before_index: index + 1,
                    limit: grow_runtime::DEFAULT_HISTORY_PAGE_LIMIT,
                },
                &mut effects,
            );
        }
    }
    crate::memory_release::release_retained_memory_with("rewind-truncate");

    if inline_resubmit.is_none() {
        let msg = "Reverted conversation";
        if app.screen_mode.is_minimal() {
            agent
                .scrollback
                .push_block(RenderBlock::notice(msg.to_string()));
        } else {
            agent.show_toast(msg);
        }
    }

    if let Some(draft) = stashed_draft {
        agent.prompt.restore(draft);
    }
    if inline_resubmit.is_none()
        && let Some(text) = response.prompt_text.filter(|text| !text.is_empty())
    {
        if agent.prompt.text().is_empty() {
            agent.prompt.set_text(&text);
        } else {
            agent.prompt.append_text(&format!("\n{text}"));
        }
    }

    agent.set_active_pane(crate::app::agent_view::ActivePane::Prompt, &mut effects);
    agent.rewind_points = None;
    agent.scrollback.goto_bottom();

    if let Some(text) = inline_resubmit {
        if app.active_view == ActiveView::Agent(agent_id) {
            effects.extend(super::prompt::dispatch_send_prompt_inner(
                app, text, /* consume_input */ false, /* literal */ true,
                /* is_follow_up */ false,
            ));
            return effects;
        }
        if let Some(agent) = app.agents.get_mut(&agent_id) {
            if agent.prompt.text().trim().is_empty() {
                agent.prompt.set_text(&text);
            } else {
                agent.prompt.append_text(&format!("\n{text}"));
            }
        }
    }

    effects
}

pub(super) fn handle_rewind_points_loaded(
    app: &mut AppView,
    agent_id: AgentId,
    points: Vec<crate::views::rewind::RewindPointInfo>,
) -> Vec<Effect> {
    let Some(agent) = app.agents.get_mut(&agent_id) else {
        return vec![];
    };
    agent.rewind_points = Some(points.clone());

    let desired_target = agent
        .rewind_state
        .as_ref()
        .and_then(|s| s.selected_prompt_index);
    let stashed = agent.rewind_state.take().and_then(|s| s.stashed_draft);

    if points.is_empty() {
        if let Some(stashed) = stashed {
            agent.prompt.restore(stashed);
        }
        app.show_toast("No rewind points available");
        return vec![];
    }

    if let Some(dt) = desired_target {
        if let Some(point) = agent.rewind_point_for_local_index(dt, &points) {
            let target = point.prompt_index;
            let anchor = agent.rewind_entry_index(target);
            let draft = stashed.or_else(|| stash_prompt(&mut agent.prompt));
            if let Some(entry_idx) = anchor {
                agent.scrollback.set_selected(Some(entry_idx));
            }
            agent.rewind_state = Some(crate::views::rewind::RewindState::new_confirm(
                anchor.unwrap_or(0),
                target,
                point.prompt_preview.clone(),
                agent.inline_edit.is_some(),
                false,
                draft,
            ));
        } else {
            agent.rewind_points = None;
            if let Some(draft) = stashed {
                agent.prompt.restore(draft);
            }
            app.show_toast("No safe point before the selected prompt");
        }
    } else {
        let mut sorted = points.clone();
        sorted.sort_by(|a, b| b.prompt_index.cmp(&a.prompt_index));
        let draft = stashed.or_else(|| stash_prompt(&mut agent.prompt));
        let initial_anchor = sorted
            .first()
            .map(|p| agent.rewind_entry_index(p.prompt_index).unwrap_or(0))
            .unwrap_or(0);
        agent.rewind_state = Some(crate::views::rewind::RewindState {
            phase: crate::views::rewind::RewindPhase::Picker {
                points: sorted,
                selected: 0,
            },
            anchor_entry_idx: initial_anchor,
            stashed_draft: draft,
            selected_prompt_index: None,
        });
        agent.scrollback.scroll_to_entry_center(initial_anchor);
    }
    vec![]
}

pub(super) fn handle_rewind_execute_failed(
    app: &mut AppView,
    agent_id: AgentId,
    error: String,
) -> Vec<Effect> {
    let Some(agent) = app.agents.get_mut(&agent_id) else {
        return vec![];
    };
    agent.pending_inline_resubmit = None;
    let anchor = agent
        .rewind_state
        .as_ref()
        .map(|s| s.anchor_entry_idx)
        .unwrap_or(0);
    let draft = agent.rewind_state.take().and_then(|s| s.stashed_draft);
    agent.rewind_state = Some(crate::views::rewind::RewindState {
        phase: crate::views::rewind::RewindPhase::Error {
            message: format!("Rewind outcome unknown. Reload session to verify. {error}"),
        },
        anchor_entry_idx: anchor,
        stashed_draft: draft,
        selected_prompt_index: None,
    });
    vec![]
}

pub(super) fn rewind_execution_binding_is_current(
    app: &AppView,
    agent_id: AgentId,
    session_id: &event_model::SessionId,
    session_binding_epoch: u32,
) -> bool {
    app.agents.get(&agent_id).is_some_and(|agent| {
        agent.session.session_id.as_ref() == Some(session_id)
            && agent.session_binding_epoch == session_binding_epoch
    })
}

pub(super) fn show_rewind_execution_notice(app: &mut AppView, message: &str) {
    if app.screen_mode.is_minimal()
        && let ActiveView::Agent(id) = app.active_view
        && let Some(agent) = crate::minimal_api::app_visible_agent_mut(app, id)
    {
        agent
            .scrollback
            .push_block(RenderBlock::notice(message.to_string()));
    } else {
        app.show_toast(message);
    }
}

fn begin_rewind_read(agent: &mut crate::app::agent_view::AgentView) -> uuid::Uuid {
    let id = uuid::Uuid::new_v4();
    agent.rewind_read = Some((id, agent.session_binding_epoch));
    id
}

pub(super) fn accept_rewind_read(
    app: &mut AppView,
    result: &crate::app::actions::TaskResult,
) -> bool {
    use crate::app::actions::TaskResult;
    use crate::views::rewind::RewindPhase;
    let (agent_id, request_id) = match result {
        TaskResult::RewindPointsLoaded {
            agent_id,
            request_id,
            ..
        }
        | TaskResult::RewindPointsFailed {
            agent_id,
            request_id,
            ..
        } => (agent_id, request_id),
        _ => return true,
    };
    let Some(agent) = app.agents.get_mut(agent_id) else {
        return false;
    };
    let owns_request = agent
        .rewind_read
        .as_ref()
        .is_some_and(|(id, epoch)| id == request_id && agent.session_binding_epoch == *epoch);
    let owns_phase = agent
        .rewind_state
        .as_ref()
        .is_some_and(|state| matches!(state.phase, RewindPhase::Loading));
    if !owns_request || !owns_phase {
        return false;
    }
    agent.rewind_read = None;
    true
}
