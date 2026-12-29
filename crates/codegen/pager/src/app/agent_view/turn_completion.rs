//! Finalizing a turn from a terminal turn signal.
//!
//! The durable, persisted and replayed `GrowSessionUpdate::TurnCompleted`
//! and the driver's `PromptResponse` are the two terminal rails. Both enter
//! the same first-wins finalizer ([`finalize_prompt_terminal`]): the first
//! signal whose prompt id exactly matches the running turn wins, finishes
//! the turn, pushes the marker, and runs the full turn-end teardown exactly
//! once. The losing rail contributes only its extra metadata — a late
//! `PromptResponse` merges usage / structured output / error details into
//! [`crate::app::session::AgentSession::finalized_pr_meta`] instead of
//! re-finishing or re-marking.
//!
//! The durable rail may only finalize a *terminal* turn state
//! (`TurnRunning`/`TurnCancelling`). While a turn is still `TurnSubmitting`
//! (the prompt RPC is in flight and the server has not confirmed the
//! foreground) a durable terminal is **Ignored** so an unrelated prior/wake
//! turn completion cannot kill the newly submitting prompt; submission errors
//! settle via `PromptResponse`, and live `RuntimeEvent::Snapshot` resyncs
//! settle via `TurnReconciled`. The PR rail is the driver's own RPC terminal
//! and may finalize from `TurnSubmitting`.

use std::time::Duration;

use crate::notifications::NotificationEventKind;
use crate::event_model;
use crate::scrollback::blocks::SessionEvent;

use super::AgentView;
use crate::app::root::dispatch::drain_root_permission_queue;
use crate::app::session::FinalizedPrMeta;

/// Push a turn-terminal marker ("Turn completed/cancelled/failed"), folding
/// any pending stop/stop_failure hook runs into it so they render inline
/// (right-justified) on the marker line instead of as a standalone block.
///
/// Both marker rails route through here: the driver's `PromptResponse` and
/// durable terminal finalization — the single finalizer pushes the marker
/// only when it wins the first-wins gate. (Wake turns route through
/// `finish_wake_turn` in acp_handler, which maps their stop reason and calls
/// here only when a marker is due.) `event == None`
/// (bash turns, rate-limit / re-auth UX that replaces the marker) flushes the
/// held hooks as the legacy standalone lifecycle block so failures stay
/// visible.
///
/// A stamped stash folds only on an exact ending-id match. On a mismatch it
/// flushes standalone (the ending turn is THE turn — an older stash has no
/// marker coming). An unstamped stash keeps the legacy
/// stashed-during-this-turn heuristic.
impl AgentView {
    pub(super) fn push_turn_terminal_marker(
        &mut self,
        event: Option<SessionEvent>,
        ending_prompt_id: Option<&str>,
    ) {
        let pending = self.pending_stop_hooks.take();
        let groups = match pending {
            None => Vec::new(),
            Some(pending) => {
                let stale = match (pending.prompt_id.as_deref(), ending_prompt_id) {
                    (Some(stashed), Some(ending)) => stashed != ending,
                    (Some(_), None) => true,
                    (None, _) => false,
                };
                if stale {
                    for (name, runs) in pending.groups {
                        self.scrollback.push_lifecycle_hooks(name, runs);
                    }
                    Vec::new()
                } else {
                    pending.groups
                }
            }
        };

        match event {
            Some(event) => {
                self.push_end_marker_block(event, groups, ending_prompt_id.map(str::to_string));
            }
            None => {
                for (name, runs) in groups {
                    self.scrollback.push_lifecycle_hooks(name, runs);
                }
            }
        }
    }
}

/// Metadata a terminal signal carries beyond the prompt id. The durable
/// rail and the `PromptResponse` rail each fill the fields they know; the
/// finalizer's marker / notification decisions are driven by these options
/// so both rails converge on one teardown.
pub(in crate::app) struct TerminalMeta {
    /// Whether the signal represents a successful end (PR rail: the RPC
    /// resolved `Ok`; durable rail: the stop reason is a success reason).
    pub pr_ok: bool,
    /// Failure text (PR rail: the `Err` payload; durable rail: `agentResult`
    /// for the `error` stop reason). `None` = the signal is not a failure.
    pub failed_error: Option<String>,
    /// Whether the turn was cancelling when the signal landed (PR rail: the
    /// local state + wire stop reason; durable rail: `cancelled`).
    pub was_cancelling: bool,
    /// Bash turn: no completion marker (the execute block is the visual
    /// entry) and no TurnComplete notification.
    pub bash_turn: bool,
    /// A dedicated UX already rendered the failure (PR rail: rate-limit /
    /// model-incompatible / context-overflow; durable rail: `rate_limit`):
    /// suppress the TurnFailed marker and the error notification.
    pub skip_error_marker: bool,
    /// Whether this signal may finalize from `TurnSubmitting`. The PR rail
    /// may (the driver's own RPC terminal is authoritative); the durable
    /// rail may not — a durable terminal during `TurnSubmitting` is Ignored
    /// so an unrelated prior turn cannot close a newly submitting prompt.
    pub accepts_submitting: bool,
}

/// What applying a terminal turn signal did to one agent, plus the
/// app-level outcome the caller must apply after the agent borrow ends.
pub(in crate::app) struct TerminalOutcome {
    pub apply: TerminalApply,
    /// Turn-end notification decision (TurnComplete / AgentError), computed
    /// from the signal BEFORE `finish_turn` clears the flags it depends on
    /// (`model_failure_reported`, `bash_turn`).
    pub notification: Option<(NotificationEventKind, String)>,
    /// Whether the winning terminal represents a clean, non-bash turn whose
    /// completion may schedule the next-prompt suggestion fetch.
    pub suggestion_eligible: bool,
}

impl TerminalOutcome {
    fn ignored() -> Self {
        Self {
            apply: TerminalApply::Ignored,
            notification: None,
            suggestion_eligible: false,
        }
    }
}

/// What applying a terminal turn signal did to one agent.
pub(in crate::app) enum TerminalApply {
    /// No change: a driver turn the signal does not provably match, or a
    /// duplicate/stale terminal for an already-finished viewer turn.
    Ignored,
    /// A prompt-id-authoritative terminal won and finalized the foreground
    /// turn (marker + full teardown). The caller performs the queue/adoption
    /// handoff exactly once.
    ViewerFinalized,
}

/// Apply the durable `TurnCompleted` rail. An exact prompt id may finish
/// either a driver or a viewer immediately. A later `PromptResponse`
/// contributes only its extra metadata (see [`merge_finalized_pr_meta`]).
/// A durable terminal while the turn is still `TurnSubmitting` is Ignored
/// until `TurnStarted` confirms foreground ownership (or `TurnReconciled`
/// recovers from a live `Snapshot` resync).
impl AgentView {
    pub(in crate::app) fn finalize_turn_from_durable_terminal(
        &mut self,
        prompt_id: &str,
        stop_reason: Option<&str>,
        agent_result: Option<&str>,
    ) -> TerminalOutcome {
        let stop_reason = stop_reason.unwrap_or_default();
        let successful_stop_reason = matches!(
            stop_reason,
            "end_turn" | "max_tokens" | "max_turn_requests" | "refusal"
        );
        let meta = TerminalMeta {
            pr_ok: successful_stop_reason,
            failed_error: match stop_reason {
                "error" => Some(
                    agent_result
                        .map(str::to_string)
                        .unwrap_or_else(|| "unknown error".to_string()),
                ),
                "cancelled" | "rate_limit" if !successful_stop_reason => None,
                _ if !successful_stop_reason => Some(format!(
                    "unknown turn stop reason: {}",
                    if stop_reason.is_empty() {
                        "<missing>"
                    } else {
                        stop_reason
                    }
                )),
                _ => None,
            },
            was_cancelling: stop_reason == "cancelled",
            bash_turn: self.bash_turn,
            skip_error_marker: stop_reason == "rate_limit",
            accepts_submitting: false,
        };
        self.finalize_prompt_terminal(Some(prompt_id), meta)
    }

    /// First-wins prompt transition shared by both terminal rails. State alone
    /// is insufficient: an old terminal may arrive after a new turn has started,
    /// so every terminal signal must carry the exact prompt identity. The shell
    /// owns that protocol invariant; a pid-less response is never attributed by
    /// Pager state heuristics.
    ///
    /// The winning signal runs the ENTIRE turn-end teardown (permission queue
    /// drain, plan approval dismissal, cancel-panel cleanup, bash wrap-up,
    /// prompt-suggestion wipe) exactly once; the losing signal must not repeat
    /// any of it.
    pub(in crate::app) fn finalize_prompt_terminal(
        &mut self,
        prompt_id: Option<&str>,
        mut meta: TerminalMeta,
    ) -> TerminalOutcome {
        let current_prompt_id = self.session.current_prompt_id.clone();
        match (&current_prompt_id, prompt_id) {
            // Exact identity gate: a pid-bearing signal must match the running
            // turn's pid, or it is not this turn's terminal.
            (Some(current), Some(pid)) if current != pid => return TerminalOutcome::ignored(),
            // A pid-bearing signal with no running turn can never match.
            (None, Some(_)) => return TerminalOutcome::ignored(),
            // Prompt identity is mandatory on every terminal rail.
            (_, None) => return TerminalOutcome::ignored(),
            // Exact identity match: this signal is the running turn's terminal.
            (Some(_), Some(_)) => {}
        }
        if !meta.accepts_submitting && !self.session.state.is_terminal_turn() {
            // Durable rail contract: while `TurnSubmitting` the server has not
            // confirmed the foreground, so a durable terminal cannot close the
            // newly submitting prompt.
            return TerminalOutcome::ignored();
        }

        // One error surface regardless of whether the durable notification or
        // the driver's RPC wins. Never repeat the provider failure as TurnFailed.
        meta.skip_error_marker |= self.session.model_failure_reported;

        // Capture elapsed BEFORE `mark_turn_finished()` clears `turn_started_at`.
        // The anchor was back-dated from the authoritative `turnStartMs` on
        // adoption, so this reads the same wall-clock duration the driver shows.
        let elapsed_opt = self.turn_elapsed();
        let elapsed = elapsed_opt.unwrap_or_default();
        // Read before `finish_turn()` clears it; keys the pending stop-hook stash.
        let ending_prompt_id = self
            .session
            .current_prompt_id
            .clone()
            .or_else(|| prompt_id.map(str::to_string));

        let event = terminal_marker_event(&meta, elapsed_opt, elapsed);
        let notification = terminal_notification(&meta, elapsed_opt);

        // Either the driver's RPC or the durable notification can win. Close
        // image activity at their shared exact-prompt boundary, not on one rail.
        crate::app::runtime_handler::settle_unfinished_image_recovery(
            &mut self.scrollback,
            ending_prompt_id.as_deref(),
            if meta.was_cancelling {
                "Image recovery cancelled"
            } else {
                "Image recovery interrupted"
            },
        );
        self.session.finish_turn(&mut self.scrollback);
        self.push_turn_terminal_marker(event, ending_prompt_id.as_deref());
        self.scrollback.seal_subagent_permission_group();

        // ── Full turn-end teardown (the PR rail's sequence, now shared) ──
        self.mark_turn_finished();
        self.session.activity_started_at = None;
        self.session.last_activity = None;

        // Drain all queued permission requests — the turn is over, so any
        // pending permissions are stale. Send Cancelled to each.
        drain_root_permission_queue(self);

        // Dismiss any active plan approval or review — the turn that produced
        // it has completed, so the state is stale.
        if let Some(mut pav) = self.plan_approval_view.take() {
            pav.close_stale_waiter();
            self.plan_next_comment_id = pav.next_comment_id;
            self.prompt.restore(pav.stashed_prompt);
            self.line_viewer = None;
        }

        self.cancel_turn_view = None;
        self.cancel_turn_buttons.clear();

        // After a bash-mode turn, scroll to bottom so the user sees the command
        // output, but keep focus on the prompt for consistency with normal
        // prompt behavior.
        if meta.bash_turn {
            self.bash_turn = false;
            self.scrollback.goto_bottom();
        }
        // Predicted-next-prompt (tab autocomplete): wipe any stale suggestion at
        // every turn boundary.
        self.prompt.prompt_suggestion.clear();

        // First-wins winner: a late PromptResponse for this pid merges metadata
        // only. Cleared when the next turn starts (`start_turn_boundary`).
        if let Some(pid) = &ending_prompt_id {
            self.session.finalized_prompt = Some(pid.clone());
        }

        TerminalOutcome {
            apply: TerminalApply::ViewerFinalized,
            notification,
            suggestion_eligible: meta.pr_ok && !meta.was_cancelling && !meta.bash_turn,
        }
    }
}

/// Map a terminal signal to its lifecycle marker. Preserves both rails'
/// rules exactly:
/// - an RPC failure → `TurnFailed`, unless a dedicated UX already rendered
///   it (rate-limit / context-overflow / model-incompatible, or the durable
///   `rate_limit` stop reason);
/// - a cancel → `TurnCancelled`;
/// - a bash turn → no marker (the execute block is the visual entry);
/// - anything else → `TurnCompleted`.
///
/// `elapsed_opt` is the raw turn span (a `TurnFailed` without an anchor
/// renders "Turn failed: …" instead of "in 0.0s"); the other markers use the
/// zero-anchored `elapsed`.
fn terminal_marker_event(
    meta: &TerminalMeta,
    elapsed_opt: Option<Duration>,
    elapsed: Duration,
) -> Option<SessionEvent> {
    if let Some(error) = meta.failed_error.as_deref() {
        if meta.skip_error_marker {
            return None;
        }
        return Some(SessionEvent::TurnFailed {
            error: error.to_string(),
            elapsed: elapsed_opt,
        });
    }
    if meta.was_cancelling {
        return Some(SessionEvent::TurnCancelled { elapsed });
    }
    if meta.bash_turn || (!meta.pr_ok && meta.skip_error_marker) {
        return None;
    }
    Some(SessionEvent::TurnCompleted {
        elapsed: Some(elapsed),
        delivered_to: None,
    })
}

const MAX_NOTIFICATION_ERROR_BODY_CHARS: usize = 200;

fn clamp_notification_error_body(error: &str) -> String {
    let normalized = error.split_whitespace().collect::<Vec<_>>().join(" ");
    let full = format!("Error: {normalized}");
    let mut chars = full.chars();
    let prefix: String = chars.by_ref().take(MAX_NOTIFICATION_ERROR_BODY_CHARS).collect();
    if chars.next().is_none() {
        return full;
    }
    let truncated: String = prefix
        .chars()
        .take(MAX_NOTIFICATION_ERROR_BODY_CHARS - 1)
        .collect();
    format!("{}…", truncated.trim_end())
}

/// Turn-end notification decision, computed from the signal before
/// `finish_turn` clears the flags it depends on. Both rails converge: a
/// viewer's turn end resets the terminal title and notifies exactly like the
/// driver's.
fn terminal_notification(
    meta: &TerminalMeta,
    elapsed_opt: Option<Duration>,
) -> Option<(NotificationEventKind, String)> {
    if meta.pr_ok && !meta.was_cancelling && !meta.bash_turn {
        let body = match elapsed_opt {
            Some(d) => format!("Turn complete in {}.", crate::util::format_duration(d)),
            None => String::from("Turn complete."),
        };
        Some((NotificationEventKind::TurnComplete, body))
    } else if let Some(error) = meta.failed_error.as_deref() {
        if meta.skip_error_marker {
            None
        } else {
            Some((
                NotificationEventKind::AgentError,
                clamp_notification_error_body(error),
            ))
        }
    } else {
        None
    }
}

/// Merge a late `PromptResponse`'s metadata into the record for the turn the
/// durable rail already finalized. Called only when
/// [`crate::app::session::AgentSession::finalized_prompt`] matches the response's pid: the response
/// is the same turn's RPC terminal, so only its extra data is applied — no
/// finish, no marker, no drain, no adoption handoff (all ran once at the
/// first-wins finalize).
impl AgentView {
    pub(in crate::app) fn merge_finalized_pr_meta(
        &mut self,
        result: &Result<event_model::PromptResponse, String>,
    ) {
        let incoming = match result {
            Ok(pr) => FinalizedPrMeta {
                usage: pr
                    .meta
                    .as_ref()
                    .and_then(|meta| meta.get("usage"))
                    .cloned()
                    .and_then(|usage| serde_json::from_value(usage).ok()),
                structured_output: pr
                    .meta
                    .as_ref()
                    .and_then(|m| m.get("structuredOutputError"))
                    .and_then(|v| v.as_str())
                    .map(|e| Err(e.to_string()))
                    .or_else(|| {
                        pr.meta
                            .as_ref()
                            .and_then(|m| m.get("structuredOutput"))
                            .cloned()
                            .map(Ok)
                    }),
                error: None,
            },
            Err(err) => FinalizedPrMeta {
                usage: None,
                structured_output: None,
                error: Some(err.clone()),
            },
        };
        // Fill missing fields only, so a second late response cannot clobber
        // data the first one already contributed.
        let slot = self
            .session
            .finalized_pr_meta
            .get_or_insert_with(FinalizedPrMeta::default);
        if slot.usage.is_none() {
            slot.usage = incoming.usage;
        }
        if slot.structured_output.is_none() {
            slot.structured_output = incoming.structured_output;
        }
        if slot.error.is_none() {
            slot.error = incoming.error;
        }
    }
}

#[cfg(test)]
#[path = "turn_completion/tests.rs"]
mod tests;
