# Design: fix-mid-turn-interject-preempt-and-thinking-split

## Two-Tier Mid-Turn User Input Semantics
1. **Default Enter while busy (`DraftQueue` → passive `steer`)**:
   - `submit_prompt_for(..., false)` continues enqueueing into `DraftQueue` so the item is displayed in `QueuePane` above the composer and remains editable/holdable/removable while the active model step or tool runs.
   - Add a shared atomic helper `drain_next_ready_draft_as_steer(session, draft_queue, event_tx, session_id)`:
     - Checks `is_root_conversation_active(session)`.
     - Pops the next non-held draft via `DraftQueue::pop_next_for_idle()` (respecting `held_by_edit_id`).
     - Dispatches Solaris `directive("steer", [message], opts)` so Solaris absorbs it at the very next `BoundaryCommit` without aborting any active thinking or running tools.
     - Restores the draft to the front of `DraftQueue` if dispatch fails while active; falls back to idle `submit_parts` on active→idle TOCTOU.
     - Emits `QueueUpdated` and `UserPromptAccepted { is_interjection: true }` on success.
   - Invoke `drain_next_ready_draft_as_steer` at step boundaries:
     - Synchronously at the tail of `wrap_native_tool` (for `ctx.conversation_id == "main"`, right before returning the tool result to Solaris, guaranteeing the `steer` directive is staged BEFORE Solaris advances `PairReceipts` → `BoundaryCommit`).
     - In `project_watch_event` when `cid == "main"` and a `"tool"` event reaches a terminal lifecycle (`Completed | Failed | Cancelled | Backgrounded`) to cover Solaris-native and MCP tools that do not run through `wrap_native_tool`.
   - For text-only turns (no tool calls), the draft stays in `DraftQueue` until `Idle` and drains cleanly via `drain_next_ready_draft_if_idle`.

2. **Second Enter (empty composer) / Click `Send now` / `Ctrl+Enter` (`interrupt`)**:
   - In `submit_prompt_for(..., true)`, `queue_interject_for`, and `steer_conversation_for`:
     - When the target conversation is active, dispatch Solaris `directive("interrupt", [message], opts)` with `DirectiveOptions::new()` (`cancel_running_tools = false`, `reclaim_queued_inputs = None` → `false`).
     - Solaris's `ConversationTurnDriver::fire_interrupt_signal` immediately aborts `active_model_abort`, exits `Sampling` with `StepSamplingOutcome::RetryLoop`, enters `BoundaryCommit`, commits the user message, and begins fresh sampling (`req_2`).
   - Keep internal non-user directives (control switches via `apply_pending_controls`, scheduled `/loop` wakeups) on Solaris `"steer"` so non-user deliveries never preempt active user-facing generation.

3. **Pager TUI Thinking-Block Fence**:
   - In `crates/codegen/pager/src/acp/tracker.rs::finish_streaming_for_interjection`:
     - Finish active `current_thinking` (removing empty pre-created blocks) and `current_agent_msg`.
     - Take `self.sampling_attempt`, remove it from `self.sampling_preview_entries`, and insert it into `self.accepted_sampling_attempts`.
     - Any late/in-flight `ReasoningDelta` or `TextDelta` tagged with the interrupted `(request_id, attempt)` is rejected by `sampling_preview_rejected(&key)` and never creates a split second Thinking block below the user prompt bubble.
     - Fresh deltas from the new post-interrupt `request_id` open a clean Thinking/message block below the user bubble.
