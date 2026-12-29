# Tasks: fix-v3-queue-turn-lifecycle-contracts

## 1. Queue Identity, Reconciliation & Send-Now (P0-1, P0-2, P1-2)
- [x] 1.1 Update `DraftQueue` to preserve optional client `prompt_id` on enqueue (`enqueue_with_id_and_skill_info`) and support optional combining (`pop_next_batch_for_idle`).
- [x] 1.2 Thread `prompt_id` through `submit_prompt_with_skills_for` and `submit_queued_prompt` (`compose_prompt_request_id`); emit `UserPromptAccepted` + `QueueUpdated` on direct `submit_parts` and unify `project_watch_event` idle drain with `drain_next_ready_draft_if_idle`.
- [x] 1.3 In Pager (`runtime_handler.rs`, `session/mod.rs`, `dispatch/prompt.rs`), ungate `resolve_send_now_awaiting_confirm`, reconcile/retire `optimistic_prompt_echoes` and `optimistic_queue_ids` on `QueueUpdated`/`UserPromptAccepted`/`TurnStarted`/`PromptResponse(Err)`, sync queue pane on error retirement, and auto-dispatch `Effect::QueueInterject` when a parked Send-Now confirms.

## 2. Turn Lifecycle Terminal Gate & Watchdog Scope (P0-3, P0-4)
- [x] 2.1 Add `prompt_id: Option<String>` to `RuntimeEvent::{TurnStarted, TurnCompleted, TurnFailed, TurnCancelled}` and populate it from Solaris `requestId` in `project_watch_event` and from local `! <cmd>` `prompt_id` in `execute_local_bash_turn_for`.
- [x] 2.2 Remove `ensure_streaming_turn_active` from `TurnCompleted` / `TurnFailed` / `TurnCancelled` in `runtime_handler.rs`, track `active_runtime_turn_id` on `AgentSession`, guard `TurnStarted` promotion from `TurnSubmitting`, and pass event-scoped identity to `finalize_turn_from_durable_terminal`.
- [x] 2.3 Tighten `query_prompt_status_for` so explicit `prompt_id = Some(pid)` returns `PromptStatusSnapshot::Absent` on miss instead of falling through to `turns.last()`.

## 3. QueuePane Edit Hold Versioning & Batch-Complete Step-Boundary Steer (P1-1, P1-4)
- [x] 3.1 Keep `DraftQueueItem.version` invariant across `hold_for_edit` and `release_edit`, validate `expected_version` / conflicting holds, return confirmed item version from `queue_hold_for_edit_for`, and propagate real version in `Effect::QueueHoldEdit` (removing redundant release after `QueueEdit`).
- [x] 3.2 Remove `ToolCallLifecycle::Backgrounded` from `is_main_tool_step_boundary`, guard step-boundary steer draining on `!has_other_active_foreground_work` across `wrap_native_tool`/`wrap_mcp_tool`/`project_watch_event("tool")`, and wire `[ui].combine_queued_prompts` into `RuntimeConfig`/`RuntimeController`/`DraftQueue`.

## 4. `/rewind` Reconstruction, Background Auto-Wake & Headless Wait Loop (P2-1)
- [x] 4.1 Reconstruct `retained_plan`, `plan_approved`, clear `pending_plan_review`, sync `behavior`/`agent` from `main` `activeBinding` in `rewind_session_for_at_head`, and clear `draft_queue` on explicit `/rewind` (preserving it on `withdraw_prompt_for`).
- [x] 4.2 Update `spawn_tool_notification_pump` (`ToolNotification::TaskCompleted`) to auto-wake `"main"` via `post_to_inbox` for normal (`exit_code == 0`), error/signal, and monitor natural exits whenever `!snap.block_waited && !snap.explicitly_killed`.
- [x] 4.3 Keep `headless.rs` consuming `"main"` events while `opts.wait_for_background` is enabled until background tasks, child subagents, and `"main"` wake/summary turns settle (or timeout expires), and include `is_root_conversation_active` in `wait_for_background_work`.

## 5. Regression Tests & Full Verification
- [x] 5.1 Add unit & E2E regression tests covering P0-1, P0-2, P0-3, P0-4, P1-1, P1-2, P1-4, and P2-1a/b/c across `grow-runtime` and `pager`.
- [x] 5.2 Run `openspec validate --all --strict --no-interactive`, `cargo test -p grow-runtime`, `cargo test -p pager --lib`, `cargo test -p pager --test settings_e2e`, `cargo test -p pager-minimal`, and `cargo test -p cli --bin grow`.
- [x] 5.3 Record verification evidence, check off tasks, archive the change with `openspec archive`, and re-run strict OpenSpec validation.
