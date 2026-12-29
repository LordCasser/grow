# Verification Record: `add-pager-runtime-contract-tests`

## Test Target & Default Execution

- Target: `crates/codegen/pager/tests/runtime_contract_e2e.rs` (default-enabled, zero `#[ignore]` cases, plain `cargo test -p pager --test runtime_contract_e2e` with default feature set).
- Harness facade: `crates/codegen/pager/src/contract_harness.rs` (`#[doc(hidden)] pub mod contract_harness`), driving real `AppView::handle_input` / `dispatch::dispatch` -> `checkpoint_input_intent` + `effects::execute` -> `RuntimeController` (with mock `solaris_agent::Protocol`) -> `WatchStream` -> `runtime_handler::handle_runtime_event` + `app.pending_effects`.

## Covered Contract Scenarios (12 tests)

1. `normal_prompt_streaming_completes_once_and_ignores_stale_terminals`
2. `busy_turn_server_queue_drains_on_idle_and_next_idle_submit_succeeds`
3. `queue_pane_hold_edit_save_cancel_release_and_stale_version`
4. `send_now_interjection_handles_parked_race_and_confirmed_queue_item`
5. `cancel_mid_streaming_and_early_submitting_return_clean_idle`
6. `rewind_round_trip_resets_transcript_behavior_and_draft_queue`
7. `tool_approval_round_trip_mutates_file_and_completes_turn`
8. `concurrent_tool_batch_gates_steer_until_sibling_tool_settles`
9. `turn_end_toctou_direct_submit_retires_optimistic_echo_cleanly`
10. `combine_queued_prompts_merges_unheld_drafts_and_renders_each_bubble`
11. `immediate_cancel_during_turn_submitting_before_checkpoint_never_submits_zombie_turn`
12. `high_frequency_delta_burst_preserves_turn_completed_and_delta_ordering`

## Commands & Results

- Pre-integration verification (5 consecutive runs of 10-test suite): `10 passed; 0 failed` (`1.29s–1.50s`).
- Integrated verification after `RuntimeEventReceiver` adaptation and cross-stream tests (3 consecutive runs of `cargo test -p pager --test runtime_contract_e2e`):
  - Run 1: `12 passed; 0 failed; finished in 1.57s`
  - Run 2: `12 passed; 0 failed; finished in 1.64s`
  - Run 3: `12 passed; 0 failed; finished in 1.59s`
- `cargo clippy --workspace --all-targets` (with `await_holding_lock = "deny"` and `large_enum_variant = "warn"`): exit 0, 0 warnings in `contract_harness.rs`, `runtime_contract_e2e.rs`, `local_drafts.rs`, and `lib.rs`.
- `openspec validate --all --strict --no-interactive`: `22 passed, 0 failed`.
