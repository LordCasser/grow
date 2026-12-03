//! Prompt suggestion gate, bash-mode shell history autocomplete trigger,
//! and follow-up suggestion chip lifecycle on [`AgentView`].

use super::{AgentView, FollowUps, MAX_PENDING_FOLLOW_UPS};

impl AgentView {
    /// Refresh the gate for the predicted-next-prompt ghost (tab
    /// autocomplete): it only shows on an idle session's normal prompt.
    pub(crate) fn refresh_prompt_suggestion_gate(&mut self) {
        self.prompt.prompt_suggestion.enabled = crate::views::prompt_suggestion::resolve_enabled();
        self.prompt.prompt_suggestion_active = self.prompt_input_mode
            == super::PromptInputMode::Normal
            && matches!(self.prompt_mode, super::PromptMode::Normal)
            && !self.session.state.is_busy();
    }

    /// Log the `shown` diagnostics impression for the prompt-suggestion ghost
    /// at its first actual visibility — once per installed suggestion.
    pub(crate) fn log_prompt_suggestion_shown_if_visible(&mut self) {
        let Some(ghost) = self.prompt.prompt_suggestion_ghost() else {
            return;
        };
        let full = format!("{}{ghost}", self.prompt.text());
        if !self.prompt.prompt_suggestion.mark_shown_logged() {
            return;
        }
        let (chars, words) = crate::views::prompt_suggestion::suggestion_size(&full);
        diagnostics::session_ctx::log_event(diagnostics::events::PromptSuggestion {
            action: diagnostics::events::PromptSuggestionAction::Shown,
            chars,
            words,
        });
    }

    /// Notify the suggestion controller that the prompt text changed.
    /// Shell suggestions are a bash-mode (`!`) feature.
    pub(crate) fn notify_suggestion_text_changed(&mut self) -> Option<super::actions::Effect> {
        use crate::views::suggestion_controller::SuggestionAction;

        if self.prompt_input_mode != super::PromptInputMode::Bash {
            self.prompt.suggestions.clear_ghost();
            return None;
        }

        let snap = self.prompt.slash_state.snapshot();
        let slash_active = snap.active;
        let has_inline_ghost = snap.inline_ghost.is_some();
        let text = self.prompt.text().to_owned();
        let action = self
            .prompt
            .suggestions
            .text_changed(&text, slash_active, has_inline_ghost)?;

        match action {
            SuggestionAction::Matched => None,
            SuggestionAction::Debounce { generation } => {
                Some(super::actions::Effect::DebounceSuggestions {
                    agent_id: self.session.id,
                    generation,
                })
            }
        }
    }

    /// Apply a `grow/follow_ups` notification, keyed by `response_id` (newest-response-wins).
    pub(crate) fn apply_follow_ups(
        &mut self,
        response_id: String,
        prompt_id: &str,
        suggestions: Vec<String>,
    ) -> bool {
        if self
            .follow_ups
            .as_ref()
            .is_some_and(|c| c.response_id == response_id)
        {
            if self
                .follow_ups
                .as_ref()
                .is_some_and(|c| c.suggestions == suggestions)
            {
                return false;
            }
            self.follow_up_chips.clear();
            self.hovered_follow_up_chip = None;
            if suggestions.is_empty() {
                self.follow_up_seen.remove(&response_id);
                self.follow_ups = None;
                self.follow_up_shown_prompt_id = None;
            } else {
                self.follow_ups = Some(FollowUps {
                    response_id,
                    suggestions,
                });
                self.follow_up_shown_prompt_id = Some(prompt_id.to_owned());
            }
            return true;
        }

        let current_prompt_id = self.session.current_prompt_id.as_deref();
        let is_current_turn = current_prompt_id == Some(prompt_id);
        let names_other_active_turn = current_prompt_id.is_some_and(|cur| prompt_id != cur);

        if self.follow_up_seen.contains_key(&response_id) {
            if is_current_turn && !suggestions.is_empty() {
                self.follow_up_chips.clear();
                self.hovered_follow_up_chip = None;
                self.follow_ups = Some(FollowUps {
                    response_id,
                    suggestions,
                });
                self.follow_up_shown_prompt_id = Some(prompt_id.to_owned());
                return true;
            }
            return false;
        }

        if names_other_active_turn {
            if !suggestions.is_empty() {
                self.buffer_pending_follow_ups(prompt_id.to_owned(), response_id, suggestions);
            }
            return false;
        }

        let had_chips = self.follow_ups.take().is_some();
        self.follow_up_shown_prompt_id = None;
        self.follow_up_chips.clear();
        self.hovered_follow_up_chip = None;
        if suggestions.is_empty() {
            return had_chips;
        }
        self.follow_up_seen
            .insert(response_id.clone(), self.follow_up_next_gen);
        self.follow_up_next_gen += 1;
        self.follow_ups = Some(FollowUps {
            response_id,
            suggestions,
        });
        self.follow_up_shown_prompt_id = Some(prompt_id.to_owned());
        true
    }

    fn buffer_pending_follow_ups(
        &mut self,
        prompt_id: String,
        response_id: String,
        suggestions: Vec<String>,
    ) {
        let is_new_key = self
            .follow_up_pending
            .insert(
                prompt_id.clone(),
                FollowUps {
                    response_id,
                    suggestions,
                },
            )
            .is_none();
        if is_new_key {
            self.follow_up_pending_order.push_back(prompt_id);
            if self.follow_up_pending_order.len() > MAX_PENDING_FOLLOW_UPS
                && let Some(evicted) = self.follow_up_pending_order.pop_front()
            {
                self.follow_up_pending.remove(&evicted);
            }
        }
    }

    pub(crate) fn flush_pending_follow_ups(&mut self, prompt_id: &str) -> bool {
        let Some(pending) = self.follow_up_pending.remove(prompt_id) else {
            return false;
        };
        if let Some(pos) = self
            .follow_up_pending_order
            .iter()
            .position(|p| p == prompt_id)
        {
            self.follow_up_pending_order.remove(pos);
        }
        self.apply_follow_ups(pending.response_id, prompt_id, pending.suggestions)
    }

    pub(crate) fn clear_follow_ups(&mut self) {
        self.follow_ups = None;
        self.follow_up_shown_prompt_id = None;
        self.follow_up_chips.clear();
        self.hovered_follow_up_chip = None;
    }

    pub(crate) fn reset_follow_ups_for_reload(&mut self) {
        self.reset_follow_ups_for_reload_preserving(None);
    }

    pub(crate) fn reset_follow_ups_for_reload_preserving(&mut self, keep_prompt_id: Option<&str>) {
        let kept = keep_prompt_id.and_then(|keep| {
            let displayed = self
                .follow_up_shown_prompt_id
                .as_deref()
                .filter(|shown| *shown == keep)
                .and_then(|_| self.follow_ups.clone());
            displayed
                .or_else(|| self.follow_up_pending.get(keep).cloned())
                .map(|entry| (keep.to_owned(), entry))
        });

        self.follow_ups = None;
        self.follow_up_shown_prompt_id = None;
        self.follow_up_chips.clear();
        self.hovered_follow_up_chip = None;
        self.follow_up_seen.clear();
        self.follow_up_next_gen = 0;
        self.follow_up_pending.clear();
        self.follow_up_pending_order.clear();
        if let Some((pid, entry)) = kept {
            self.follow_up_pending.insert(pid.clone(), entry);
            self.follow_up_pending_order.push_back(pid);
        }
    }

    pub(crate) fn follow_up_chip_at(&self, col: u16, row: u16) -> Option<usize> {
        self.follow_up_chips
            .iter()
            .position(|r| r.contains((col, row).into()))
    }

    pub(crate) fn set_hovered_follow_up_chip(&mut self, idx: Option<usize>) -> bool {
        if self.hovered_follow_up_chip == idx {
            return false;
        }
        self.hovered_follow_up_chip = idx;
        true
    }
}
