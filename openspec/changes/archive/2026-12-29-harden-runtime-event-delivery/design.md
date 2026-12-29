# Design: Harden Runtime Event Delivery and Headless Lag Recovery

## Architectural First Principles

### 1. Why a Single Per-Subscriber Ordered Queue Beats Split Channels

Splitting control/lifecycle events and streaming deltas onto two independent channels introduces an unsolvable ordering hazard unless you re-introduce sequence barriers that effectively rebuild a single queue: if a receiver `select!`s across both channels or drains the control channel first, `TurnCompleted`, `TurnFailed`, `TurnCancelled`, `AttemptRetry`, or `ToolCallState` can overtake trailing `TextDelta`/`ReasoningDelta` of the same turn—causing headless to exit early with truncated text or Pager to close a turn before its final tokens render.

Instead, each subscriber owns **one** FIFO queue (`SubscriberQueue`) protected by a short-lived `parking_lot::Mutex` and paired with a `tokio::sync::Notify`:

- **Event tiers**:
  - **Streaming deltas** (coalesceable and sheddable under subscriber overflow): `RuntimeEvent::TextDelta`, `RuntimeEvent::ReasoningDelta`, `RuntimeEvent::ToolProgress`.
  - **Control / lifecycle / state events** (strictly non-droppable): every other `RuntimeEvent` variant (`TurnStarted`, `TurnCompleted`, `TurnFailed`, `TurnCancelled`, `AttemptRetry`, `ToolCallState`, `InteractionRequested`, `InteractionSettled`, `PlanDecisionAccepted`, `QueueUpdated`, `UserPromptAccepted`, `Snapshot`, `ConversationPhaseChanged`, `SubagentUpdated`, `Compaction*`, `ContextUpdated`, `UsageUpdated`, `TaskBoardUpdated`, config/model/behavior/agent/permission/goal/tool/MCP/skill/hook updates).
- **Barrier-respecting in-place tail coalescing**:
  - When a streaming delta arrives, scan backwards from the queue tail (up to `COALESCE_SCAN_WINDOW = 64` live entries), stopping immediately at **any** non-delta control/lifecycle/state event (global causal barrier).
  - For `TextDelta` and `ReasoningDelta`, merge into the latest matching `(session_id, conversation_id, turn_id, request_ref, attempt)` frame of the same kind as long as no opposing `TextDelta`/`ReasoningDelta` for the same `(session_id, conversation_id)` intervenes and both `max_coalesced_delta_bytes` (default `256 KiB`) and `max_delta_bytes` (default `8 MiB`) are respected.
  - For `ToolProgress`, replace the latest matching `(session_id, conversation_id, turn_id, call_id)` message in place when within `max_delta_bytes`.
- **O(1) amortized delta-only eviction**:
  - Track live streaming delta slots in an auxiliary `live_deltas: VecDeque<(u64, usize)>` keyed by monotonic slot sequence `seq = head_seq + idx`.
  - When pushing a new streaming delta would exceed `max_delta_items` (default `4096`) or `max_delta_bytes` (default `8 MiB`), pop the oldest entry from `live_deltas`, replace its `items[idx]` with a `None` tombstone, decrement `delta_bytes`, increment `pending_delta_lag`, and trim any leading tombstones. (If the incoming delta itself exceeds `max_delta_bytes` or `max_delta_items == 0`, drop the incoming delta and increment `pending_delta_lag`.)
  - When `tombstones > 1024 && tombstones * 2 >= items.len()`, compact `items` in linear time and rebuild `live_deltas`—guaranteeing O(1) amortized push/evict/pop and strictly bounded tombstone overhead even under unbounded delta churn on a stalled subscriber.
- **Non-blocking synchronous send & leak-free subscriber lifecycle**:
  - `EventHub` stores `parking_lot::Mutex<Vec<Weak<SubscriberInner>>>`.
  - `send` locks `subscribers`, upgrades live `Weak` pointers while pruning dropped ones via `retain`, releases `subscribers` BEFORE acquiring any per-subscriber lock (zero nested locks), moves the envelope without cloning when `live.len() == 1`, and notifies each woken receiver outside its queue lock.
  - `Drop for EventHub` marks `closed = true` and notifies all live receivers; receivers drain any pending lag and queued events in FIFO order before observing `Closed`.
- **Cancel-safe `recv()`**:
  - `recv()` creates and pins `notify.notified()`, calls `enable()` BEFORE calling synchronous `try_recv_inner()`, and only awaits `notified` on `Empty`—eliminating lost wakeups, preserving 100% `tokio::select!` cancel-safety, and never holding any lock across `.await`.

### 2. Authoritative Headless Reconciliation on Lag and `slow-observer`

Even with a lossless control tier inside `RuntimeEventSender`, two overflow paths can still affect `headless.rs`:
1. A slow stdout pipe exceeds the receiver's `8 MiB` delta budget and receives `RuntimeRecvError::Lagged(skipped)` (streaming deltas were shed, though control events remain queued).
2. Solaris `WatchStream` itself hits `slow-observer` (e.g. a single multi-MB frame) and `spawn_watch_driver` reconnects and emits `RuntimeEvent::Snapshot`—potentially **after** `turn_completed`/`turn_failed`/`turn_cancelled` already occurred in Solaris.

Headless recovery closes both paths:
- Before `submit_prompt`, headless captures `baseline_turn_id = controller.latest_main_turn_id_for(Some(&snap.session_id)).await` and `baseline_message_index = snap.history.latest_index`, and submits with a unique `headless_prompt_id`.
- In the headless event loop (`run_headless_event_loop`):
  - On `Err(RuntimeRecvError::Lagged(skipped))` or `Ok(RuntimeEvent::Snapshot(_))`: mark `saw_lag_or_snapshot = true` and `needs_reconcile = true`.
  - Because `tokio::select!` is `biased;` with `rx.recv()` ahead of `std::future::ready(()), if needs_reconcile`, ALL already-queued events in `rx` (such as `ToolCallState`, trailing deltas, or `TurnCompleted`) are drained in exact FIFO order BEFORE reconciliation queries Solaris.
  - Once `rx` drains empty with `needs_reconcile == true`, headless calls `controller.reconcile_main_turn_for(...)`, which inspects Solaris `session.turns(Some("main"))` strictly after `baseline_turn_id` (preventing false completion against prior turns on `--resume`).
  - If the turn is still `Active`, headless stays in the loop (retaining `saw_lag_or_snapshot = true` so if `TurnCompleted` arrives later, any missing text/thought is still reconciled).
  - If the turn is durably `Completed` / `Failed` / `Cancelled`, headless reconciles missing assistant text/thought/tool calls cleanly without duplicating already-emitted content:
    - `Json`: replaces buffered `text_buffer`/`thought_buffer` with authoritative persisted text/reasoning before `on_end()`.
    - `Plain` / `StreamingJson` / `StreamingMessagesJson`: emits missing suffix when already-emitted text is a strict prefix of authoritative text (or full text if nothing was emitted yet), emits any unseen persisted `TranscriptToolCall`s, updates `usage` & `structured_output`, honors `wait_for_background`, and terminates cleanly with valid output.
- The `cancel.cancelled()` drain loop also handles `RuntimeRecvError::Lagged` (continuing to drain queued terminals) and `RuntimeEvent::Snapshot` (reconciling terminal status immediately instead of waiting out the full 2s timeout).

### 3. `clippy::await_holding_lock` Cleanup

- Scope `state.overlay.write()` in `controller.rs::apply_hooks_action_for` so the `parking_lot::RwLockWriteGuard` drops before `self.all_open_sessions().await`.
- Drop `proto.requests.lock().unwrap()` guards before `ctrl.shutdown().await` in the 5 flagged `e2e_runtime.rs` tests.
