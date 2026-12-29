# Tasks

- [x] 1. Add minimal `#[doc(hidden)] pub mod contract_harness` in `crates/codegen/pager/src/contract_harness.rs` (wired in `src/lib.rs`), un-gate `LocalDraftRuntime::with_test_root`, and add `futures` dev-dependency in `crates/codegen/pager/Cargo.toml`.
- [x] 2. Implement default-enabled in-process contract test suite in `crates/codegen/pager/tests/runtime_contract_e2e.rs` covering normal streaming + stale terminal protection, busy-turn server queue + idle drain, QueuePane Hold/Edit/Save/Release + stale version, Send-Now parked & confirmed interjection, mid-turn & pre-stream Cancel, `/rewind` round-trip, tool approval round-trip, concurrent tool batch steer gating, turn-end TOCTOU direct submit reconciliation, and `combine_queued_prompts` merge semantics.
- [x] 3. Adapt `crates/codegen/pager/src/contract_harness.rs` to `grow_runtime::events::{RuntimeEventReceiver, RuntimeRecvError}` and add integrated cross-stream contract tests verifying immediate pre-checkpoint `TurnSubmitting` cancellation (zero zombie turns) and high-frequency delta burst lossless `TurnCompleted` / delta ordering (12 tests total).
- [x] 4. Verify `cargo test -p pager --test runtime_contract_e2e` passes cleanly and deterministically across consecutive runs with default feature flags.
- [x] 5. Verify `cargo clippy --workspace --all-targets` (with `await_holding_lock = "deny"` and `large_enum_variant = "warn"`) and `openspec validate --all --strict --no-interactive` pass cleanly.

