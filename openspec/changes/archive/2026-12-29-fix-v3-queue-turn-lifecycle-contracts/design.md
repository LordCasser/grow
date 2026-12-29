# Design: Grow v3 Queue, Turn Lifecycle, Watchdog, Rewind, Background Wake, and Headless Fixes

## 1. Queue Identity & Optimistic Echo Reconciliation (P0-1, P0-2, P1-2)

- **Single identity across client & runtime**:
  - `DraftQueue::enqueue_with_id_and_skill_info(id: Option<&str>, text, attachments, skill_info)` preserves a non-empty, non-duplicate client `prompt_id` as `DraftQueueItem.id` (falling back to `q-{next_id}`).
  - `submit_queued_prompt(session, parts, prompt_id: Option<&str>)` passes `prompt_id` into `compose_prompt_request_id(session, prompt_id)` so Solaris `requestId` carries `grow.<node>.<seq>.<prompt_id>`.
- **Direct-submit reconciliation**:
  - In `submit_prompt_with_skills_for`, after direct `state.session.submit_parts(...)` succeeds:
    1. Resolve `resolved_prompt_id` (from `prompt_id` or parsed from `request_id`).
    2. Emit `RuntimeEvent::UserPromptAccepted { conversation_id: "main", message_id: Some(resolved_prompt_id), text, is_interjection: false }` whenever `display_text` is `Some` (local drains in `dispatch/queue.rs` already stamp `block.message_id = Some(prompt_id)`, so `runtime_handler.rs` deduplicates without double-painting).
    3. Emit `RuntimeEvent::QueueUpdated(state.draft_queue.read().snapshot().items)` so any optimistic echo on the client is deterministically reconciled.
- **Unified idle-drain helper**:
  - Extract a single shared helper `drain_next_ready_draft_if_idle_parts(session, state_opt, draft_queue, combine_enabled, event_tx)` reused by both `drain_next_ready_draft_if_idle` and `project_watch_event("conversation_state", cid == "main" && lifecycle == "idle")`.
  - It pops either one item or a combined batch (see §4), broadcasts `QueueUpdated(remaining)`, submits via `submit_queued_prompt(session, parts, Some(&lead_id))`, restores all popped items in order on error, and emits `RuntimeEvent::UserPromptAccepted { message_id: Some(item.id), text, is_interjection: false }` for each admitted item.
- **Pager optimistic echo lifecycle & parked Send-Now**:
  - Retire an optimistic echo (`app.optimistic_prompt_echoes`, `app.shared_prompt_queues`, `root.session.shared_queue`, `root.session.optimistic_queue_ids`) whenever:
    - `UserPromptAccepted` arrives with `message_id: Some(id)`,
    - `TurnStarted` arrives with `prompt_id: Some(id)` (or matching `turn_id`),
    - `PromptResponse(Err)` arrives for non-running `response_pid` (plus `agent.sync_queue_pane()`),
    - `RuntimeEvent::QueueUpdated(items)` arrives: remove confirmed IDs (`items` contains `id`) from `optimistic_prompt_echoes`, merge only still-unconfirmed optimistic echoes at tail into `shared_queue`, call `root.session.resolve_send_now_awaiting_confirm(&broadcast_entries, running_pid)` (now non-`#[cfg(test)]`), and when it returns `Some((id, version))` while a turn is running, emit `Effect::QueueInterject`.

## 2. Authoritative Turn Lifecycle Identity & Watchdog Scope (P0-3, P0-4)

- **`RuntimeEvent` turn events carry `prompt_id: Option<String>`**:
  - `TurnStarted`, `TurnCompleted`, `TurnFailed`, `TurnCancelled` include `prompt_id: Option<String>`, populated in `project_watch_event` via `ev["requestId"].as_str().and_then(parse_prompt_request_id).map(|(_, _, pid)| pid.to_owned())`, and in `execute_local_bash_turn_for` via the caller's `prompt_id: Option<&str>`.
- **Pager `AgentSession::active_runtime_turn_id`**:
  - Tracks the Solaris `turn_id` currently bound to `current_prompt_id` (cleared in `finish_turn` / `mark_turn_finished`).
  - `TurnStarted` (`"main"`):
    - If `Idle`: adopts `prompt_id.unwrap_or(turn_id)` and sets `active_runtime_turn_id = Some(turn_id)`.
    - If `TurnSubmitting`: transitions to `TurnRunning` ONLY when `prompt_id` matches `current_prompt_id` (or `prompt_id.is_none()` and `current_prompt_id == Some(turn_id)`), binding `active_runtime_turn_id = Some(turn_id)`. Does NOT let an unrelated wake/old turn hijack a `TurnSubmitting` prompt.
  - `TurnCompleted` / `TurnFailed` / `TurnCancelled` (`"main"`):
    - NEVER call `ensure_streaming_turn_active`.
    - Update `session_usage` on `TurnCompleted`, then if `state.is_idle()`, return without finalizing or emitting a `"Worked for 0.0s"` marker.
    - Compute `terminal_pid`: `prompt_id` if present; else if `state.is_terminal_turn() && active_runtime_turn_id == Some(turn_id)` use `current_prompt_id`; else `turn_id`.
    - Pass `terminal_pid` directly to `finalize_turn_from_durable_terminal` so `turn_completion.rs`'s First-Wins identity check and `accepts_submitting: false` guard operate intact.
- **Scoped `query_prompt_status_for`**:
  - When `prompt_id` is `Some(pid)`, after checking `turns` (by `turnId` / `requestId`) and `draft_queue` (by `item.id == pid`), immediately `return Some(PromptStatusSnapshot::Absent)`. Unscoped fallback (`is_conversation_active` / `turns.last()`) executes ONLY when `prompt_id.is_none()`.

## 3. QueuePane Edit Hold Versioning & Batch-Complete Step-Boundary Steer (P1-1, P1-4)

- **Edit hold versioning**:
  - `DraftQueueItem.version` tracks content revision (starts at `1`, increments ONLY on `edit_text`).
  - `DraftQueue::hold_for_edit(&mut self, id: &str, expected_version: Option<u64>, edit_id: impl Into<String>) -> Result<u64, &'static str>` checks item existence, optional `expected_version == item.version`, and no conflicting active hold; sets `held_by_edit_id = Some(edit_id)`, bumps `self.version`, leaves `item.version` unchanged, and returns `Ok(item.version)`.
  - `DraftQueue::release_edit` clears `held_by_edit_id`, bumps `self.version`, leaves `item.version` unchanged.
  - `RuntimeController::queue_hold_for_edit_for` returns `anyhow::Result<Option<u64>>` (or typed version); `Effect::QueueHoldEdit` returns `version: actual_version`, aligning Hold → Confirm → Save (`edit_text`) → Remove (`remove`) on the exact content revision. Remove the redundant trailing `queue_release_edit_for` in `Effect::QueueEdit`.
- **Concurrent tool batch boundary & `combine_queued_prompts`**:
  - Remove `ToolCallLifecycle::Backgrounded` from `is_main_tool_step_boundary`.
  - Add `has_other_active_foreground_work(session, turn_id, exclude_call_ref)` checking `session.tool_facts(Some("main"), Some(turn_id), None, 0)` for any other call in `queued | awaiting_approval | running` AND `session.interactions().list_pending(Some("main"))` non-empty.
  - Gate `drain_next_ready_draft_as_steer` in `wrap_native_tool`, `wrap_mcp_tool`, and `project_watch_event("tool")` on `!has_other_active_foreground_work(...)`.
  - Parse `[ui].combine_queued_prompts` into `RuntimeConfig.combine_queued_prompts` (default `false`), expose `RuntimeController::set_combine_queued_prompts(bool)` (called from `Effect::PersistSetting` on toggle + config hot-reload), and support `DraftQueue::pop_next_batch_for_idle(combine: bool)` merging consecutive unheld plain items (`attachments.is_empty() && skill_information.is_none() && !text.trim_start().starts_with('/') && !text.starts_with("! ")`) separated by `"\n\n"`, emitting one `UserPromptAccepted` per item.

## 4. `/rewind` Reconstruction, Background `TaskCompleted` Wake, and Headless Wait Loop (P2-1)

- **`/rewind` host state reconstruction**:
  - In `rewind_session_for_at_head(..., clear_draft_queue: bool)`:
    - Reconstruct `gate.retained_plan` via `reconstruct_retained_plan_state(&state.session)`, clear `gate.pending_plan_review`, and update `state.plan_approved` from the reconstructed plan.
    - Extend `sync_main_binding_into_state` to parse `activeBinding.instructionPreset` (`<agent>::<behavior>`) / fallback `settlePreset` & `instructions`, updating `state.behavior`, `state.active_agent`, `meta.behavior`, `meta.agent_name`, and emitting `RuntimeEvent::BehaviorChanged` + `RuntimeEvent::AgentChanged` + `publish_behavior_availability` when changed.
    - Clear `state.draft_queue` and broadcast `RuntimeEvent::QueueUpdated(vec![])` when `clear_draft_queue == true` (explicit `/rewind` / `rewind_to_prompt_for`), while passing `clear_draft_queue = false` from `withdraw_prompt_for` so withdrawing a single submitted turn does not discard unrelated queued drafts.
- **Background `TaskCompleted` auto-wake**:
  - In `spawn_tool_notification_pump` -> `ToolNotification::TaskCompleted(snap)`:
    - Always update `gate.background_tasks` and broadcast `RuntimeEvent::BackgroundTasksUpdated`.
    - When `!snap.block_waited && !snap.explicitly_killed`, deliver a `post_to_inbox` wake (`conversation_id = Some("main")`, `wake = Some("always")`) covering normal exit (`exit_code == 0`), non-zero exit, signal termination, and monitor natural exit (using source `"monitor"` for monitors and `"background_task"` for detached bash commands, with structured `data` containing `taskId`, `exitCode`, `signal`, `outputFile`).
- **Headless `--wait-for-background`**:
  - Add `RuntimeController::has_pending_background_or_root_work(&self) -> bool` checking `bg_running || child_running || is_root_conversation_active(&state.session)`.
  - Update `wait_for_background_work` to also wait while `is_root_conversation_active(&state.session)` is true (with a short settle grace when background/child work just finished so a synchronous inbox wake turn isn't missed).
  - In `headless.rs`: when `opts.wait_for_background` is `true`, receiving `"main"` `TurnCompleted` records the latest `turn_id`/`usage`/`structured_output` and keeps the event loop running until `bg_running == false && child_running == false && !is_root_conversation_active` (with a deadline at `opts.background_wait_timeout` + 100ms polling tick once waiting for background completion), so all wake/summary turns stream to stdout/JSON before `emitter.on_end(...)` and `controller.shutdown()`.
