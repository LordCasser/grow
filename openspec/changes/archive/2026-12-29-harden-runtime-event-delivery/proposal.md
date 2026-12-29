# Proposal: Harden Runtime Event Delivery and Headless Lag Recovery

## Why

1. `crates/grow-runtime/src/controller.rs` currently publishes every `RuntimeEventEnvelope` through a single `tokio::sync::broadcast::channel(1024)`. Under high-frequency streaming delta bursts (`TextDelta`, `ReasoningDelta`, `ToolProgress`, or multi-subagent bursts), slow subscribers hit `RecvError::Lagged`, which drops **arbitrary** unread events—including lifecycle/control events (`TurnStarted`, `TurnCompleted`, `TurnFailed`, `TurnCancelled`, `ToolCallState`, `InteractionRequested`, `QueueUpdated`, `UserPromptAccepted`, `AttemptRetry`, `Snapshot`, etc.).
2. In `crates/codegen/pager/src/headless.rs`, `RecvError::Lagged` only logs `tracing::warn!` and continues, the cancel drain loop ignores `Lagged` silently, and `RuntimeEvent::Snapshot` (emitted by `spawn_watch_driver` after a Solaris `WatchStream` `slow-observer` reconnect) is matched by `_ => {}`. If a turn finishes across a lag or `slow-observer` reconnect, `grow -p` can hang indefinitely or emit truncated/corrupted JSON/JSONL output.
3. In `crates/codegen/pager/src/app/root/event_loop.rs`, spurious `Lagged` errors caused by streaming delta bursts force full snapshot and history page refetches across every open session and silently drop transient control/notice events.
4. Additionally, workspace Clippy auditing identified 6 `clippy::await_holding_lock` hazards in our owned files (`controller.rs:850` holding a `parking_lot::RwLockWriteGuard` across `.await` and 5 test lock guards in `e2e_runtime.rs`).

## What Changes

1. **Single-queue ordered per-subscriber event bus (`crates/grow-runtime/src/events.rs`, `controller.rs`)**
   - Replace `tokio::sync::broadcast::channel(1024)` behind `RuntimeEventSender` with a synchronous, non-blocking, per-subscriber ordered event bus (`RuntimeEventSender` / `RuntimeEventReceiver` / `RuntimeRecvError` / `RuntimeTryRecvError` / `RuntimeEventChannelConfig`).
   - Preserve strict FIFO ordering across all events on a single per-subscriber queue—never splitting control and deltas across racing channels, so `TurnCompleted`/`TurnFailed`/`TurnCancelled`/`AttemptRetry`/`ToolCallState` can NEVER overtake preceding `TextDelta`/`ReasoningDelta` of the same turn.
   - Coalesce contiguous same-stream `TextDelta`/`ReasoningDelta` (bounded by `max_coalesced_delta_bytes`, strictly behind any non-delta control barrier and never crossing turn/attempt/kind boundaries) and supersede in-place same-call `ToolProgress` updates, absorbing multi-thousand-chunk bursts without lag or redundant timers (Solaris `.with_coalesce_deltas(true)` remains untouched).
   - Bound unread streaming delta memory (`max_delta_items`, `max_delta_bytes`) per subscriber by shedding ONLY oldest streaming deltas (`TextDelta`, `ReasoningDelta`, `ToolProgress`) with O(1) amortized tombstone compaction and surfacing `RuntimeRecvError::Lagged(n)` while keeping every non-delta control/lifecycle/state event intact in exact FIFO order.
   - Prune dropped subscribers via `Weak` references on send/subscribe so disconnected receivers never leak memory, and keep `send()` synchronous and lock-order-safe without blocking slow consumers.
2. **Authoritative headless turn reconciliation & lag/snapshot recovery (`crates/grow-runtime/src/controller.rs`, `crates/codegen/pager/src/headless.rs`)**
   - Add `MainTurnReconcileState` (`events.rs`) and `RuntimeController::latest_main_turn_id_for` / `RuntimeController::reconcile_main_turn_for` (`controller.rs`) to inspect authoritative post-baseline `"main"` turn status, usage, structured output, and persisted assistant transcript messages without ever misattributing prior turns on `--resume`.
   - Update `headless.rs` to submit prompts with a unique `prompt_id`, track baseline turn/message watermarks, handle `RuntimeRecvError::Lagged` and `RuntimeEvent::Snapshot` in both the main loop and cancel drain loop by draining any queued events first and reconciling against authoritative runtime state, and backfill missing text/thought/tool calls cleanly across `Plain`, `Json`, `StreamingJson`, and `StreamingMessagesJson` without hanging, duplicating output, or breaking JSON/NDJSON schemas.
3. **Pager event-loop integration & `await_holding_lock` cleanup (`crates/codegen/pager/src/app/root/event_loop.rs`, `controller.rs`, `e2e_runtime.rs`)**
   - Migrate `event_loop.rs` to `RuntimeEventReceiver` / `RuntimeRecvError` / `RuntimeTryRecvError`, preserving delta-lag history recovery while eliminating burst-induced control loss.
   - Fix the 6 `clippy::await_holding_lock` sites (`controller.rs:850` and `e2e_runtime.rs:863,1101,1294,1706,1928`).

## Impact

- Crates touched: `crates/grow-runtime`, `crates/codegen/pager`.
- OpenSpec capabilities updated: `solaris-runtime-host`, `client-surfaces`.
- No new external dependencies; no redundant timer coalescers; `RuntimeController::query_prompt_status_for` preserved.
