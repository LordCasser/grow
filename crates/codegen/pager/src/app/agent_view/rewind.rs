//! Rewind picker: anchor syncing, dim ranges, and key/mouse handling.
use super::AgentView;
use crate::app::actions::Action;
use crate::app::root::InputOutcome;
use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
impl AgentView {
    /// The local turn number of a paginated transcript can start anywhere on
    /// the branch. Match its message index before falling back to live rows.
    pub(in crate::app) fn rewind_point_for_local_index<'a>(
        &self,
        local: usize,
        points: &'a [crate::views::rewind::RewindPointInfo],
    ) -> Option<&'a crate::views::rewind::RewindPointInfo> {
        if let Some(index) = self.history_window.turn_message_indices.get(local) {
            return points.iter().find(|point| point.message_index == *index);
        }
        points
            .iter()
            .find(|point| point.prompt_index == local + self.rewind_turn_offset())
    }

    fn rewind_turn_offset(&self) -> usize {
        if self.history_window.has_older {
            self.history_window
                .total_turns
                .saturating_sub(self.history_window.turn_message_indices.len())
        } else {
            0
        }
    }

    pub(in crate::app) fn rewind_entry_index(&self, prompt_index: usize) -> Option<usize> {
        let local = if let Some(point) = self
            .rewind_points
            .as_deref()
            .and_then(|points| points.iter().find(|p| p.prompt_index == prompt_index))
            && let Some(last) = self.history_window.newest_index
            && point.message_index <= last
        {
            self.local_turn_index_for_message(point.message_index)?
        } else {
            prompt_index.checked_sub(self.rewind_turn_offset())?
        };
        crate::app::root::dispatch::find_user_prompt_entry_for_shell_index(&self.scrollback, local)
    }

    pub(super) fn sync_rewind_anchor_to_picker(&mut self) {
        let prompt_index = {
            let Some(ref rw) = self.rewind_state else {
                return;
            };
            let crate::views::rewind::RewindPhase::Picker {
                ref points,
                selected,
            } = rw.phase
            else {
                return;
            };
            let Some(point) = points.get(selected) else {
                return;
            };
            point.prompt_index
        };
        let entry_idx = self.rewind_entry_index(prompt_index);
        if let Some(ref mut rw) = self.rewind_state {
            rw.anchor_entry_idx = entry_idx.unwrap_or(0);
        }
        if let Some(idx) = entry_idx {
            self.scrollback.scroll_to_entry_center(idx);
        }
    }
    pub(super) fn rewind_dim_from_entry(&self) -> Option<usize> {
        let rw = self.rewind_state.as_ref()?;
        match &rw.phase {
            crate::views::rewind::RewindPhase::Picker { .. }
            | crate::views::rewind::RewindPhase::Confirm { .. }
            | crate::views::rewind::RewindPhase::Executing { .. } => Some(rw.anchor_entry_idx),
            crate::views::rewind::RewindPhase::Loading
            | crate::views::rewind::RewindPhase::CancelOffer { .. }
            | crate::views::rewind::RewindPhase::Error { .. } => None,
        }
    }
    /// Refresh the scrollback's "awaiting user input" marks so the renderer
    /// can swap the running-spinner bullet for a pulsing-circle bullet on
    /// tool entries that are blocked on a permission prompt or
    /// `ask_user_question`.
    ///
    /// Recomputed every frame because the queue/question state is fully
    /// owned by `AgentView` and changes asynchronously; doing a fresh
    /// clear+rebuild keeps the mark and the view of record from drifting
    /// out of sync (e.g. on Cancelled requests we never observe a
    /// matching "pop" event).
    ///
    /// Cheap: O(entries) for the clear plus O(permission_queue +
    /// question_view) lookups via the tracker, both tiny in practice.
    ///
    /// Called once per frame from `AgentView::draw` in the full TUI; minimal
    /// mode bypasses that draw path, so its commit pass
    /// ([`crate::minimal::commit::commit_active`]) calls this itself to keep a
    /// tool blocked on a permission/question out of the committed frontier.
    pub(crate) fn sync_pending_user_input_marks(&mut self) {
        self.scrollback.clear_all_pending_user_input();
        for perm in &self.permission_queue {
            let tc_id = perm.request.request.tool_call.tool_call_id.0.as_ref();
            if let Some(entry_id) = self.session.tracker.pending_tool_entry_id(tc_id) {
                self.scrollback.set_pending_user_input(entry_id, true);
            }
        }
        if let Some(qv) = self.question_view.as_ref()
            && let Some(entry_id) = self.session.tracker.pending_tool_entry_id(&qv.tool_call_id)
        {
            self.scrollback.set_pending_user_input(entry_id, true);
        }
    }
    pub(super) fn handle_rewind_key(&mut self, key: &KeyEvent) -> InputOutcome {
        let Some(ref state) = self.rewind_state else {
            return InputOutcome::Unchanged;
        };
        let input = crate::views::rewind::handle_rewind_key(state, key);
        match input {
            crate::views::rewind::RewindInput::MoveUp => {
                if let Some(ref mut rw) = self.rewind_state {
                    crate::views::rewind::move_cursor(&mut rw.phase, -1);
                    self.sync_rewind_anchor_to_picker();
                }
                InputOutcome::Changed
            }
            crate::views::rewind::RewindInput::MoveDown => {
                if let Some(ref mut rw) = self.rewind_state {
                    crate::views::rewind::move_cursor(&mut rw.phase, 1);
                    self.sync_rewind_anchor_to_picker();
                }
                InputOutcome::Changed
            }
            crate::views::rewind::RewindInput::ConfirmCursor => {
                let Some(ref state) = self.rewind_state else {
                    return InputOutcome::Unchanged;
                };
                let resolved = crate::views::rewind::confirm_cursor(&state.phase);
                Self::rewind_input_to_outcome(resolved)
            }
            other => Self::rewind_input_to_outcome(other),
        }
    }
    /// Map a terminal `RewindInput` (one that doesn't itself move the cursor)
    /// to the corresponding `InputOutcome`. Shared by the key and mouse paths
    /// so the two can't drift.
    fn rewind_input_to_outcome(input: crate::views::rewind::RewindInput) -> InputOutcome {
        use crate::views::rewind::RewindInput;
        match input {
            RewindInput::Dismissed => InputOutcome::Action(Action::RewindDismiss),
            RewindInput::CancelTurnThenProceed => InputOutcome::Action(Action::RewindCancelOffer),
            RewindInput::Confirm(target) => InputOutcome::Action(Action::RewindConfirm(target)),
            RewindInput::BackToPicker => InputOutcome::Action(Action::RewindBackToPicker),
            RewindInput::DismissError => InputOutcome::Action(Action::RewindDismissError),
            RewindInput::PickerSelect(prompt_index) => {
                InputOutcome::Action(Action::RewindPickerSelect(prompt_index))
            }
            RewindInput::MoveUp
            | RewindInput::MoveDown
            | RewindInput::ConfirmCursor
            | RewindInput::Consumed => InputOutcome::Changed,
        }
    }
    /// Mouse handler for the rewind overlay. `Moved` moves the cursor
    /// (`selected` for picker, `active_idx` for radio phases) and syncs
    /// the scrollback preview on the picker. `Down(Left)` either
    /// dispatches a synthesized key (radio) or `PickerSelect` (picker).
    /// Mouse handler for the rewind overlay. `Moved` moves the cursor
    /// to the row under the pointer; `Down(Left)` moves the cursor then
    /// activates that row (Enter-equivalent). Geometry comes from
    /// `rewind_row_at`, which mirrors `render_rewind_overlay`'s layout.
    pub(super) fn handle_rewind_mouse(&mut self, mouse: &MouseEvent) -> InputOutcome {
        use crate::views::rewind::{rewind_activate, rewind_row_at, set_rewind_cursor};
        let Some(rw) = self.rewind_state.as_mut() else {
            return InputOutcome::Unchanged;
        };
        let area = self.pane_areas.prompt;
        let Some(idx) = rewind_row_at(&rw.phase, area, mouse.column, mouse.row) else {
            return InputOutcome::Unchanged;
        };
        match mouse.kind {
            MouseEventKind::Moved => {
                if set_rewind_cursor(&mut rw.phase, idx) {
                    InputOutcome::Changed
                } else {
                    InputOutcome::Unchanged
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                set_rewind_cursor(&mut rw.phase, idx);
                let is_picker =
                    matches!(rw.phase, crate::views::rewind::RewindPhase::Picker { .. });
                let activated = rewind_activate(&rw.phase);
                if is_picker {
                    self.sync_rewind_anchor_to_picker();
                }
                Self::rewind_input_to_outcome(activated)
            }
            _ => InputOutcome::Unchanged,
        }
    }
}
#[cfg(test)]
mod sync_rewind_anchor_to_picker_tests {
    use super::*;
    use crate::stream::model_state::ModelState;
    use crate::app::session::{AgentId, AgentSession};
    use crate::scrollback::block::RenderBlock;
    use crate::scrollback::blocks::UserPromptBlock;
    use crate::scrollback::state::ScrollbackState;
    fn make_agent() -> AgentView {
        AgentView::new(
            {
                AgentSession::new(
                    AgentId(0),
                    None,
                    ModelState::default(),
                    std::path::PathBuf::from("/tmp"),
                    grow_runtime::PermissionMode::Ask,
                )
            },
            ScrollbackState::new(),
        )
    }
    fn user_block(text: &str, pi: Option<usize>) -> RenderBlock {
        let mut b = UserPromptBlock::new(text);
        b.prompt_index = pi;
        RenderBlock::UserPrompt(b)
    }
    fn run_with_indices(prompt_indices: [Option<usize>; 3]) -> (AgentView, usize, usize, usize) {
        let mut agent = make_agent();
        let alpha = agent
            .scrollback
            .push_block(user_block("alpha", prompt_indices[0]));
        agent.scrollback.push_block(RenderBlock::agent_message("a"));
        let bravo = agent
            .scrollback
            .push_block(user_block("bravo", prompt_indices[1]));
        agent.scrollback.push_block(RenderBlock::agent_message("b"));
        let charlie = agent
            .scrollback
            .push_block(user_block("charlie", prompt_indices[2]));
        agent.scrollback.push_block(RenderBlock::agent_message("c"));
        let alpha_idx = agent.scrollback.index_of_id(alpha).unwrap();
        let bravo_idx = agent.scrollback.index_of_id(bravo).unwrap();
        let charlie_idx = agent.scrollback.index_of_id(charlie).unwrap();
        (agent, alpha_idx, bravo_idx, charlie_idx)
    }
    fn set_selected(agent: &mut AgentView, sel: usize) {
        use crate::views::rewind::RewindPhase;
        if let Some(rw) = agent.rewind_state.as_mut()
            && let RewindPhase::Picker { selected, .. } = &mut rw.phase
        {
            *selected = sel;
        }
    }
    fn install_picker(agent: &mut AgentView) {
        use crate::views::rewind::{RewindPhase, RewindPointInfo, RewindState};
        let pt = |pi: usize, preview: &str| RewindPointInfo {
            prompt_index: pi,
            message_index: pi as u64,
            point_id: format!("point-{pi}"),
            branch_id: "branch".into(),
            head: "head".into(),
            created_at: String::new(),
            prompt_preview: Some(preview.into()),
        };
        let points = vec![pt(2, "charlie"), pt(1, "bravo"), pt(0, "alpha")];
        agent.rewind_state = Some(RewindState {
            phase: RewindPhase::Picker {
                points,
                selected: 0,
            },
            anchor_entry_idx: 0,
            stashed_draft: None,
            selected_prompt_index: None,
        });
    }
    #[test]
    fn paged_history_binds_rewind_anchors_by_message_index() {
        let (mut agent, _, bravo_idx, _) = run_with_indices([None; 3]);
        agent.history_window.turn_message_indices = vec![12, 14, 16];
        agent.history_window.newest_index = Some(17);
        agent.history_window.total_turns = 9;
        agent.history_window.has_older = true;
        agent.rewind_points = Some(vec![crate::views::rewind::RewindPointInfo {
            prompt_index: 7,
            message_index: 14,
            point_id: "point-7".into(),
            branch_id: "branch".into(),
            head: "head".into(),
            created_at: String::new(),
            prompt_preview: Some("bravo".into()),
        }]);
        let points = agent.rewind_points.as_deref().unwrap();
        assert_eq!(
            agent.rewind_point_for_local_index(1, points),
            points.first()
        );
        assert_eq!(agent.rewind_entry_index(7), Some(bravo_idx));
        assert_eq!(agent.rewind_entry_index(5), None);
        assert!(agent.rewind_point_for_local_index(0, points).is_none());
    }
    #[test]
    fn anchor_tracks_each_picker_row_when_prompt_index_is_set() {
        let (mut agent, alpha_idx, bravo_idx, charlie_idx) =
            run_with_indices([Some(0), Some(1), Some(2)]);
        install_picker(&mut agent);
        agent.sync_rewind_anchor_to_picker();
        assert_eq!(
            agent.rewind_state.as_ref().unwrap().anchor_entry_idx,
            charlie_idx,
            "selected=0 → charlie"
        );
        set_selected(&mut agent, 1);
        agent.sync_rewind_anchor_to_picker();
        assert_eq!(
            agent.rewind_state.as_ref().unwrap().anchor_entry_idx,
            bravo_idx,
            "selected=1 → bravo"
        );
        set_selected(&mut agent, 2);
        agent.sync_rewind_anchor_to_picker();
        assert_eq!(
            agent.rewind_state.as_ref().unwrap().anchor_entry_idx,
            alpha_idx,
            "selected=2 → alpha"
        );
    }
    #[test]
    fn anchor_tracks_each_picker_row_when_prompt_index_is_missing() {
        let (mut agent, alpha_idx, bravo_idx, charlie_idx) = run_with_indices([None, None, None]);
        install_picker(&mut agent);
        agent.sync_rewind_anchor_to_picker();
        assert_eq!(
            agent.rewind_state.as_ref().unwrap().anchor_entry_idx,
            charlie_idx,
            "fallback: selected=0 → charlie"
        );
        set_selected(&mut agent, 1);
        agent.sync_rewind_anchor_to_picker();
        assert_eq!(
            agent.rewind_state.as_ref().unwrap().anchor_entry_idx,
            bravo_idx,
            "fallback: selected=1 → bravo (regression: was alpha before fix)"
        );
        set_selected(&mut agent, 2);
        agent.sync_rewind_anchor_to_picker();
        assert_eq!(
            agent.rewind_state.as_ref().unwrap().anchor_entry_idx,
            alpha_idx,
            "fallback: selected=2 → alpha"
        );
    }
}
