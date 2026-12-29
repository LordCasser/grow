# Proposal: Add In-Process Terminal-Free Pager ↔ Runtime Contract Test Suite

## Why

Prior to this change, Pager testing had a middle-layer gap:
- Unit tests under `crates/codegen/pager/src/` injected hand-crafted `TaskResult` and `RuntimeEvent` values directly into `dispatch` / `runtime_handler`, bypassing `effects::execute -> RuntimeController -> Solaris -> WatchStream -> runtime_handler`.
- `pty_e2e` tests are `#[ignore]` and slow because they spawn full binaries and PTYs.

As a result, real cross-layer protocol regressions (such as `QueueHoldEdit` version-mismatch failures, optimistic `DraftQueue` ID mismatch + parked Send-Now drops, turn-end TOCTOU echo traps, duplicate `TurnCompleted` ghosts, and concurrent tool batch premature steering) could slip past default `cargo test -p pager`.

## What Changes

1. Expose a minimal `#[doc(hidden)] pub mod contract_harness` facade in `crates/codegen/pager/src/contract_harness.rs` (wired via `crates/codegen/pager/src/lib.rs`) that drives the real in-process pipeline (`AppView::handle_input` / `dispatch::dispatch` -> `checkpoint_input_intent` + `effects::execute` -> `RuntimeController` with `protocol_override` -> `WatchStream` -> `runtime_handler::handle_runtime_event` + `app.pending_effects`) with isolated temp directories and zero PTY/terminal dependencies.
2. Allow `LocalDraftRuntime::with_test_root` to be called by `contract_harness` so integration tests never touch `~/.grow`.
3. Add `futures` to `crates/codegen/pager/Cargo.toml` `[dev-dependencies]` for deterministic mock `solaris_agent::Protocol` streams.
4. Add default-enabled (NOT `#[ignore]`) integration test suite `crates/codegen/pager/tests/runtime_contract_e2e.rs` verifying archived contracts across `input-admission`, `solaris-runtime-host`, and `client-surfaces`:
   - Normal prompt submit, streaming deltas, single `UserPrompt` / `TurnCompleted` block, stale `Idle` / `TurnSubmitting` `TurnCompleted` protection.
   - Busy-turn server queueing, `QueueUpdated` confirmation, WatchStream idle drain, `UserPromptAccepted`, clean subsequent idle submit.
   - QueuePane Hold -> Edit -> Save (`DraftQueueItem.version` invariant), Hold -> Cancel/Release, and stale `expected_version` rejection.
   - Send-now interjection both parked-before-`QueueUpdated` and confirmed-after-`QueueUpdated`.
   - Cancel / `TurnCancelled` mid-streaming turn and early pre-stream `TurnSubmitting` prompt withdrawal.
   - `/rewind` round-trip resetting scrollback, restoring Behavior, and clearing `DraftQueue`.
   - `PermissionMode::Ask` tool approval round-trip (`InteractionRequested` -> `Action::PermissionSelect` -> `ResolveInteraction`).
   - Concurrent tool batch `[read_file, search_replace]` gating step-boundary steer until sibling foreground tool/interaction settles.
   - Turn-end TOCTOU immediate-server-send direct submission retiring optimistic echo cleanly.

## Why `skip_specs: true`

This change adds test infrastructure and an integration test suite against existing archived contracts (`input-admission`, `solaris-runtime-host`, `client-surfaces`). It introduces no production behavior, CLI, wire protocol, or persistence contract changes, so `.openspec.yaml` sets `skip_specs: true` and defines no synthetic delta specs.
