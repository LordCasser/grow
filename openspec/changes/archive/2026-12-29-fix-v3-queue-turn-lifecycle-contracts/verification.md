# Verification: fix-v3-queue-turn-lifecycle-contracts

## Executed Commands & Results

- `cargo check --tests -p grow-runtime -p pager -p pager-minimal -p cli` → exit 0, 0 warnings in modified crates
- `for i in 1 2 3 4 5; do cargo test -p grow-runtime --test e2e_runtime -- e2e_concurrent_tool_batch_defers_steer_until_batch_settles_and_combines_drafts; done` → 5/5 passed (0.54s each)
- `cargo test -p grow-runtime` → **139 lib passed, 0 failed**; **34 `e2e_runtime` passed, 0 failed**
- `cargo test -p pager --lib` → **6,661 passed, 0 failed** (7 ignored)
- `cargo test -p pager --test settings_e2e` → **236 passed, 0 failed**
- `cargo test -p pager-minimal` → **107 passed, 0 failed**
- `cargo test -p cli --bin grow` → **2 passed, 0 failed**
- `openspec validate --all --strict --no-interactive` → passed

## Added Regression Evidence by Defect

| Defect | Regression Tests | Verified Behavior |
| --- | --- | --- |
| P0-1 / P1-2 | `queue::tests::enqueue_preserves_client_id_and_hold_preserves_item_version`, `e2e_direct_submit_watch_idle_drain_and_scoped_watchdog_identity`, `runtime_handler::tests::optimistic_echo_retires_on_direct_accept_and_parked_send_now_fires_on_queue_updated` | Client `prompt_id` preserved in `DraftQueue`; direct submit emits `UserPromptAccepted` + `QueueUpdated`; optimistic echoes retire cleanly without looping or blocking local queue; parked Send-Now auto-dispatches `Effect::QueueInterject` on `QueueUpdated`. |
| P0-2 | `e2e_direct_submit_watch_idle_drain_and_scoped_watchdog_identity` | WatchStream `"conversation_state"` (`idle`) reuses shared idle drain helper, passes `Some(&draft.id)` to `compose_prompt_request_id`, and emits `UserPromptAccepted`. |
| P0-3 | `e2e_direct_submit_watch_idle_drain_and_scoped_watchdog_identity`, `runtime_handler::tests::terminal_events_enforce_first_wins_no_idle_resurrection_and_protect_submitting` | Turn events carry `prompt_id` (plus synchronous `WatchStream` registration in `spawn_watch_driver`); duplicate/late `TurnCompleted` while `Idle` emits no `"Worked for 0.0s"`; unrelated `TurnCompleted` never kills `TurnSubmitting`. |
| P0-4 | `e2e_direct_submit_watch_idle_drain_and_scoped_watchdog_identity` | `query_prompt_status_for(..., Some(unknown_pid))` returns `PromptStatusSnapshot::Absent` instead of falling back to `turns.last()`, and returns `Queued { position }` for drafts matching `prompt_id`. |
| P1-1 | `queue::tests::enqueue_preserves_client_id_and_hold_preserves_item_version`, `runtime_handler::tests::queue_hold_edit_confirms_without_version_mismatch_and_allows_save` | `hold_for_edit` / `release_edit` preserve `item.version`, reject version mismatch & conflicting hold, return confirmed version to `Effect::QueueHoldEdit`, and allow subsequent `edit_text` / `remove`. |
| P1-4 | `queue::tests::pop_next_batch_for_idle_combines_plain_rows_and_stops_at_barriers`, `e2e_concurrent_tool_batch_defers_steer_until_batch_settles_and_combines_drafts` | Fast sibling tool completion does not prematurely steal `DraftQueue` while another foreground tool is running; `Backgrounded` excluded from step boundary; `[ui].combine_queued_prompts` merges consecutive plain drafts with one `UserPromptAccepted` per item. |
| P2-1a | `e2e_rewind_reconstructs_plan_syncs_behavior_and_clears_draft_queue` | `/rewind` reconstructs `retained_plan`/`plan_approved`, clears `pending_plan_review`, reverts `BehaviorId` from `activeBinding` + broadcasts `BehaviorChanged`, and clears stale `DraftQueue` on explicit `/rewind` while preserving drafts on `withdraw_prompt_for`. |
| P2-1b / P2-1c | `e2e_background_exit_zero_wakes_main_and_wait_for_background_waits_for_summary_turn` | Detached background command exiting with `exit_code == 0` auto-wakes `"main"` via `post_to_inbox` (guarded by `!block_waited && !explicitly_killed`); `wait_for_background_work` and `headless.rs` keep consuming events until background tasks, children, and `"main"` wake/summary turns settle. |
