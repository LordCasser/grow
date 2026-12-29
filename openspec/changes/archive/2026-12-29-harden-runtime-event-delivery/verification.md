# Verification: Harden Runtime Event Delivery and Headless Lag Recovery

## Automated Checks Run

1. **OpenSpec strict validation**:
   - Command: `openspec validate --all --strict --no-interactive`
   - Result: `18 passed, 0 failed` (including `change/harden-runtime-event-delivery`).

2. **`grow-runtime` unit & E2E test suites**:
   - Command: `cargo test -p grow-runtime`
   - Result:
     - `grow-runtime --lib`: `145 passed; 0 failed` (including 6 new unit tests in `events::tests`: `heavy_delta_burst_coalesces_without_dropping_or_reordering_turn_completed`, `coalescing_respects_reasoning_text_and_attempt_boundaries`, `forced_delta_overflow_sheds_only_deltas_preserves_control_fifo_and_compacts_tombstones`, `multi_subscriber_isolation_pruning_and_close_drain`, `oversized_single_delta_reports_lag_without_dropping_controls`, `recv_is_cancel_safe_under_select_and_concurrent_burst`).
     - `grow-runtime --test e2e_runtime`: `36 passed; 0 failed` (including `e2e_heavy_delta_burst_preserves_control_events_and_strict_order`, `e2e_delta_budget_overflow_sheds_only_deltas_and_preserves_lifecycle_order`, and existing `e2e_watch_reconnect_preserves_streamed_text_and_terminal_order`).

3. **`pager` unit & headless recovery tests**:
   - Command: `cargo test -p pager --lib`
   - Result: `6665 passed; 0 failed; 7 ignored` (including `headless::tests`: `25 passed; 0 failed`, covering 4 new end-to-end recovery tests against `RuntimeController` + `MockInferenceServer`: `headless_recovers_cleanly_from_receiver_delta_lag_for_json_and_streaming_messages`, `headless_reconciles_snapshot_when_turn_completed_before_watch_reconnect`, `headless_resumed_session_snapshot_does_not_exit_on_prior_turn`, `headless_cancel_drain_handles_lag_without_hanging`).

4. **Strict Clippy lock-across-await & enum-size verification**:
   - Command: `cargo clippy -p grow-runtime -p pager --all-targets -- -A clippy::never_loop -D clippy::await_holding_lock -D clippy::large_enum_variant`
   - Result: exit 0 (`0` `await_holding_lock` violations, including all 6 previously reported sites fixed at `controller.rs:850` and `e2e_runtime.rs:{863,1101,1294,1706,1928}`; `0` unallowed `large_enum_variant` violations). Note: `-A clippy::never_loop` only bypasses the pre-existing `worktree.rs:227` finding fixed separately by `@hygiene-guardrails`.

## Scenario-to-Test Traceability

| Spec Scenario | Verified By |
| --- | --- |
| Heavy streaming delta burst preserves ordering and drops no control events | `events::tests::heavy_delta_burst_coalesces_without_dropping_or_reordering_turn_completed`, `events::tests::coalescing_respects_reasoning_text_and_attempt_boundaries`, `e2e_runtime::e2e_heavy_delta_burst_preserves_control_events_and_strict_order` |
| Stalled subscriber exceeding delta budget sheds only streaming deltas and reports lag | `events::tests::forced_delta_overflow_sheds_only_deltas_preserves_control_fifo_and_compacts_tombstones`, `events::tests::oversized_single_delta_reports_lag_without_dropping_controls`, `e2e_runtime::e2e_delta_budget_overflow_sheds_only_deltas_and_preserves_lifecycle_order` |
| Dropped subscribers are pruned without blocking active senders or peers | `events::tests::multi_subscriber_isolation_pruning_and_close_drain`, `events::tests::recv_is_cancel_safe_under_select_and_concurrent_burst` |
| Headless recovers cleanly when receiver delta budget overflows | `headless::tests::headless_recovers_cleanly_from_receiver_delta_lag_for_json_and_streaming_messages`, `headless::tests::headless_cancel_drain_handles_lag_without_hanging` |
| Headless reconciles when Solaris watch reconnects via Snapshot after turn completion | `headless::tests::headless_reconciles_snapshot_when_turn_completed_before_watch_reconnect` |
| Resumed headless session does not exit early on a prior completed turn during lag reconciliation | `headless::tests::headless_resumed_session_snapshot_does_not_exit_on_prior_turn` |

## Integrated Verification Summary

- Added `drained += 1` inside `event_loop.rs`'s `RuntimeTryRecvError::Lagged` drain arm and verified `high_frequency_delta_burst_preserves_turn_completed_and_delta_ordering` in `crates/codegen/pager/tests/runtime_contract_e2e.rs`.
- Full integrated suite: `openspec validate --all --strict --no-interactive` (22/22), `cargo clippy --workspace --all-targets` (exit 0 with `await_holding_lock = "deny"` and `large_enum_variant = "warn"`), `cargo test -p grow-runtime --lib` (148/148), `cargo test -p grow-runtime --test e2e_runtime` (36/36), `cargo test -p pager --lib` (6650/6650; 7 ignored), `cargo test -p pager --test runtime_contract_e2e` (12/12 × 3), `cargo test -p pager --test settings_e2e` (236/236), `cargo test -p pager-minimal` (107/107), `cargo test -p cli --bin grow` (2/2).
