# Verification: Consolidate Pager Queue Projection and Retire v2 Prompt Watchdog

## Automated Checks

| Check | Result |
| --- | --- |
| `cargo test -p pager --lib` | **6647 passed; 0 failed; 7 ignored** (`11.65s`) |
| `cargo test -p pager --test settings_e2e` | **236 passed; 0 failed** (`0.09s`) |
| `cargo test -p pager-minimal` | **107 passed; 0 failed** (`0.38s`) |
| `cargo check -p pager --all-targets -p pager-minimal -p cli` | **exit 0** (0 warnings) |
| `cargo clippy -p pager --no-deps --all-targets -- -D clippy::await_holding_lock -D clippy::large_enum_variant` | **exit 0** (0 `await_holding_lock`, 0 `large_enum_variant`) |
| `openspec validate --all --strict --no-interactive` | **18 passed; 0 failed** |

## Targeted Regression Tests Added / Updated

| Test | Contract Verified |
| --- | --- |
| `app::runtime_handler::tests::server_queue_projection_partial_confirm_failure_and_rewind_snapshot` | Single `ServerQueueProjection`: partial `QueueUpdated` confirms P1 + fires parked Send-Now while preserving unconfirmed P2 at tail; `PromptResponse(Err)` retires P2 + syncs QueuePane + shows toast; `/rewind` `Snapshot` clears remaining queue cleanly. |
| `app::runtime_handler::tests::optimistic_echo_retires_on_direct_accept_and_parked_send_now_fires_on_queue_updated` | End-to-end optimistic echo confirmation, parked Send-Now `Effect::QueueInterject`, and P0-1 TOCTOU direct-submit retirement on consolidated `ServerQueueProjection`. |
| `app::agent_view::session::tests::begin_replay_window_and_session_rebind_clear_server_queue_projection` | `begin_replay_window`, `bind_session_id` (session switch), and `unbind_session_id` clear items, unconfirmed markers, and parked Send-Now state. |
| `app::runtime_handler::tests::live_snapshot_settles_stuck_child_view_and_emits_root_reconcile_effect` | Live same-session `RuntimeEvent::Snapshot` immediately settles stuck busy child views whose `SubagentEntry.lifecycle` is terminal and emits binding-checked `Effect::ReconcileTurnOnSnapshot` only when root has an open turn. |
| `app::root::dispatch::tests::turn::watchdog_shims_never_arm_timer_or_emit_polling_queries` | Confirms retired watchdog shims return `None` across `TurnSubmitting`, `TurnCancelling`, and `TurnRunning` past 120s (zero polling timers). |
| `app::root::dispatch::tests::turn::cancel_during_turn_submitting_settles_on_absent_without_hanging` | Cancelling during `TurnSubmitting` before Solaris creates a turn settles cleanly to `Idle` on `TurnCancelResolved(Absent)`. |
| `app::root::dispatch::tests::turn::cancel_error_while_running_reverts_to_turn_running_with_toast` | Failed cancel against a still-running turn reverts `TurnCancelling -> TurnRunning` with an error toast so the user can retry. |
| `app::root::dispatch::tests::turn::cancel_error_on_already_terminal_turn_finalizes_once` | Cancel racing turn completion finalizes once via First-Wins. |
| `app::root::dispatch::tests::turn::cancel_resolved_ok_while_running_defers_to_lossless_stream_and_terminal_finalizes_once` | `Ok` cancel while `Running` defers to lossless stream ordering; stale `binding_epoch` is discarded; `Ok` cancel when Solaris already reports `Terminal` finalizes immediately once (deduplicating duplicate `TurnCancelled`); `Queued` clears to `Idle`. |
| `app::root::dispatch::tests::turn_pipeline::live_snapshot_before_checkpoint_preserves_unconfirmed_echo_and_minimal_rewind_clears_it` | Live same-session `RuntimeEvent::Snapshot` racing `InputIntentCheckpointed` preserves unconfirmed optimistic echoes so `ReadyInputIntent` still dispatches (no silent drop), while Minimal-mode `RewindExecuteComplete` clears `server_queue` cleanly. |
| `app::root::dispatch::tests::turn::failed_withdrawal_reconciles_fallback_status_without_watchdog` | Failed `PromptWithdrawalComplete` reconciles `Terminal("cancelled")` to `Idle` and `Running` back to `TurnRunning`. |
| `app::root::dispatch::tests::turn::turn_reconciled_handles_terminal_queued_absent_and_stale_binding` | `TurnReconciled` preserves `TurnSubmitting` (slow hook) and running local `!cmd` bash turns on `Absent`, clears `TurnSubmitting` on `Queued`, ignores stale `binding_epoch`, and finalizes `Terminal` once. |
| `app::root::dispatch::tests::turn_pipeline::cancel_during_checkpoint_aborts_ready_send_and_restores_draft_both_orderings` | Closes both arrival orders of the pre-checkpoint `TurnSubmitting` cancel race (Order A1: abort + restore draft while `TurnCancelling`; Order A2: drop late `InputIntentCheckpointed` after settlement so no zombie turn is submitted). |
| `app::root::dispatch::tests::turn_pipeline::immediate_server_queue_send_still_passes_checkpoint_while_another_turn_runs` | Unconfirmed optimistic server-queue `SendPrompt` still dispatches `ReadyInputIntent` through `InputIntentCheckpointed`. |
| `app::root::dispatch::tests::turn_pipeline::queue_control_version_mismatch_maps_to_specific_toast_reason` | `DraftQueue` `"version_mismatch"` maps cleanly to `"prompt changed; refresh the queue"` toast. |

## Integration Follow-Up (Completed)

- Removed all 3 inert watchdog call sites (`next_prompt_watchdog_deadline`, `poll_stalled_prompt_submissions`), `lifecycle_deadline_due` (and its unit test) from `crates/codegen/pager/src/app/root/event_loop.rs`, deleted both retired shims from `dispatch/turn.rs` and their re-export from `dispatch/mod.rs`, and cleaned up shim-only assertions in `root/mod.rs`, `runtime_handler.rs`, `dispatch/tests/turn.rs`, and `dispatch/tests/turn_pipeline.rs`.
- Added integrated end-to-end contract test `immediate_cancel_during_turn_submitting_before_checkpoint_never_submits_zombie_turn` in `crates/codegen/pager/tests/runtime_contract_e2e.rs`.
- Integrated verification pass: `cargo clippy --workspace --all-targets` (exit 0 with `await_holding_lock = "deny"`), `cargo test -p pager --lib` (6650 passed; 0 failed; 7 ignored), `cargo test -p pager --test runtime_contract_e2e` (12/12 × 3 consecutive runs), `cargo test -p pager --test settings_e2e` (236/236), `cargo test -p pager-minimal` (107/107), `cargo test -p cli --bin grow` (2/2), `openspec validate --all --strict --no-interactive` (22/22).
