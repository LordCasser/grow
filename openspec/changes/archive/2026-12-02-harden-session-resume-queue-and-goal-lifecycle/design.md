# Design: Harden Session Resume, DraftQueue Atomicity, Session Deletion, and Goal Lifecycle

## 1. Resume Permission Mode & Reasoning Effort Preservation
- In `RuntimeController::open_or_create_volume`: when `permission_mode_override` is `None`, use `cfg.permission_mode` only when `create_new` is `true`; when resuming (`!create_new`), preserve `meta.permission_mode`.
- In `HeadlessOptions` (`crates/codegen/pager/src/headless.rs` + `crates/codegen/cli/src/main.rs`): track `permission_mode_override: Option<PermissionMode>` alongside `permission_mode`, and on `--resume`/`--continue` call `controller.set_permission_mode(...)` only when `permission_mode_override` is `Some`.
- In `apply_snapshot_to_agent` (`crates/codegen/pager/src/app/runtime_handler.rs`): pass `snap.model_state.current_effort` (instead of `None`) to `agent.session.models.set_current(...)`.

## 2. DraftQueue Atomicity, Restoration, TOCTOU & Idle Drain
- `DraftQueue::reorder`: validate length, duplicate IDs, and membership of every ID into an index list before reordering `self.items`.
- `DraftQueue::push_front(&mut self, item: DraftQueueItem)`: re-insert a popped item at the front of `self.items` and increment `version`.
- Shared helper `drain_next_ready_draft_if_idle(&state, &event_tx)`: when `!is_root_conversation_active(&state.session)`, flush staged controls, pop the next non-held draft, emit `QueueUpdated`, submit it via `session.submit_parts(...)`, and if submission fails, restore the item via `push_front` and re-emit `QueueUpdated`.
- `submit_prompt_for`: if `force_steer` fails while active because the turn settled to idle, fall back to idle flush + `submit_parts`. If enqueued while active, re-check `!is_root_conversation_active(&state.session)` right after enqueue and invoke `drain_next_ready_draft_if_idle` if the turn became idle mid-enqueue.
- `queue_release_edit_for` & `queue_edit_text_for`: after updating the queue, call `drain_next_ready_draft_if_idle` when the root conversation is idle.
- `queue_interject_for`: if `steer` fails while active and root is now idle, fall back to `submit_parts`; if submission fails, restore `draft` via `push_front` and re-emit `QueueUpdated`.
- `project_solaris_watch_event` idle boundary: use the same restore-on-failure logic if `session.submit_parts` returns `Err`.

## 3. Session Deletion Check-Before-Close & Accurate `runtime_invalidated`
- Add `RuntimeController::is_session_open(&self, session_id: &str) -> bool` and `RuntimeController::is_session_busy(&self, session_id: &str) -> bool` (inspecting root conversation lifecycle).
- In `Effect::DeleteSession`:
  - Check `was_open = rt.is_session_open(&session_id).await`.
  - If `was_open` and `rt.is_session_busy(&session_id).await`: return `TaskResult::DeleteSessionFailed { runtime_invalidated: Some(false), error: "Session is busy; wait for the active turn to finish before deleting.", .. }` WITHOUT closing the live session.
  - If `was_open` and idle: close it (`rt.close_session(&session_id, "delete_session").await`), then attempt `rt.delete_session(&session_id).await`; if deletion fails, return `runtime_invalidated: Some(true)` so Pager retires the stale view and directs the user to `/resume`.
  - If `!was_open`: call `rt.delete_session(&session_id).await` directly; if deletion fails, return `runtime_invalidated: Some(false)`.

## 4. Goal `turn_failed` Auto-Pause, Durable Persistence & Window `token_budget`
- Add `#[serde(default)] pub baseline_tokens: u64` to `GoalState` plus `GoalState::new_with_baseline(objective, token_budget, baseline_tokens)`.
- In `evaluate_idle_continuation`: compare `let goal_tokens = session_total_tokens.saturating_sub(state.baseline_tokens);` against `budget`.
- Record current `parse_solaris_total_tokens(&session.usage(...))` as `baseline_tokens` when creating a Goal in `execute_goal_slash_for("set", ...)` and `GoalCommand::Create`.
- In `project_solaris_watch_event` on `"turn_failed"` when `cid == "main"`: if an active `GoalState` exists, pause it (`goal.pause(format!("Goal paused after turn failure: {msg}"))`), persist `meta.goal_state`, and emit `RuntimeEvent::GoalUpdated`.
- Persist `meta.goal_state` to Solaris session metadata whenever `GoalState` mutates in `build_root_goal_settle_policy` (critic bounce, continuation increment, auto-pause/block) and `project_solaris_watch_event` (idle continuation / auto-pause / `turn_failed`).
