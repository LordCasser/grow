# Design: Consolidate Pager Queue Projection and Retire v2 Prompt Watchdog

## 1. Per-Session Queue Projection (`ServerQueueProjection`)

### Problem with 4 Mirrors
Previously, Pager duplicated server queue state across:
1. `AppView::shared_prompt_queues` (`HashMap<String, Vec<DraftQueueItem>>`)
2. `AppView::optimistic_prompt_echoes` (`HashMap<String, Vec<DraftQueueItem>>`)
3. `AgentSession::shared_queue` (`Vec<DraftQueueItem>`)
4. `AgentSession::optimistic_queue_ids` (`HashSet<String>`) + `send_now_awaiting_confirm`

Every mutation had to coordinate all four structures, and `bind_session_id` / `unbind_session_id` / `apply_snapshot_to_agent` could leave `optimistic_queue_ids` and `AppView`'s maps out of sync with `agent.session.shared_queue`.

### Unified Single Source of Truth
Introduce `ServerQueueProjection` in `crates/codegen/pager/src/app/session/mod.rs` owned directly by `AgentSession` (`pub(crate) server_queue: ServerQueueProjection`), and delete `AppView::shared_prompt_queues`, `AppView::optimistic_prompt_echoes`, `AppView::push_optimistic_prompt_echo`, `AppView::shared_prompt_queue`, and `dispatch/queue.rs::retire_optimistic_echo`.

```rust
#[derive(Debug, Default, Clone)]
pub(crate) struct ServerQueueProjection {
    items: Vec<DraftQueueItem>,
    unconfirmed_ids: HashSet<String>,
    send_now_awaiting_confirm: Option<String>,
}
```

Invariants:
- **Zero-allocation read slice**: `items(&self) -> &[DraftQueueItem]` always presents authoritative server items first in server order, followed by any still-unconfirmed optimistic echoes in submission order.
- **Unconfirmed tracking**: `unconfirmed_ids` is strictly a subset of IDs currently in `items`. `push_optimistic(prompt_id, text)` appends an echo and inserts `prompt_id` only if `prompt_id` is not already in `items`.
- **Authoritative update (`apply_server_update(server_items, running_prompt_id)`)**:
  1. Resolves `send_now_awaiting_confirm` against `server_items` and `running_prompt_id` (returning `Some((id, version))` if confirmed in `server_items`, clearing if now running or no longer in `unconfirmed_ids`, keeping parked if still in-flight unconfirmed).
  2. Retains from old `self.items` only unconfirmed echoes whose ID is neither `running_prompt_id` nor present in `server_items`.
  3. Replaces `self.unconfirmed_ids` with exactly those surviving unconfirmed IDs, and builds `self.items = server_items + surviving_unconfirmed`.
- **Authoritative snapshot (`RuntimeEvent::Snapshot`)**:
  - When `replay == true` (session switch / initial load / full replay): calls `replace_authoritative(snap.draft_queue)`, clearing `unconfirmed_ids` and `send_now_awaiting_confirm`.
  - When `same_session && !replay` (live `slow-observer` / lag-recovery snapshot): reconciles via `apply_server_update(snap.draft_queue, running_prompt_id)` so still-unconfirmed in-flight echoes awaiting `InputIntentCheckpointed` are preserved at the tail (preventing silent drops when a live snapshot races checkpoint completion) while confirmed items are replaced and parked Send-Now resolves.
- **Explicit `/rewind` (`dispatch_rewind_success`)**: clears `server_queue` and re-syncs QueuePane in both Fullscreen and Minimal modes so partial Minimal-mode rewinds also drop stale echoes.
- **Retirement (`retire(prompt_id) -> bool`)**: removes `prompt_id` from `items`, `unconfirmed_ids`, and matching `send_now_awaiting_confirm`; returns whether `items` changed.
- **Session lifecycle cleanup**: `bind_session_id` (when ID changes), `unbind_session_id`, and `begin_replay_window` all call `self.session.server_queue.clear()` (plus `sync_queue_pane()` on bind/unbind).

## 2. Retiring the v2 `QueryPromptStatus` Polling Watchdog & `response_control_epoch`

### Audit of All In-Process Stall Modes
In Grow v3, `grow-runtime` executes in-process and Wave 1 `@event-reliability` guarantees lossless ordered delivery for all control/lifecycle events (`TurnStarted`, `TurnCompleted`, `TurnFailed`, `TurnCancelled`, `QueueUpdated`, `UserPromptAccepted`, `Snapshot`, `ConversationPhaseChanged`, `SubagentUpdated`). Auditing every remaining failure mode during `TurnSubmitting`, `TurnRunning`, `TurnCancelling`, and child execution shows:

| Failure / Race Mode | Deterministic Event/Completion Path (No Polling Timer) |
| --- | --- |
| `SendPrompt` / `SendPromptBlocks` / `SendBashCommand` fails (missing session, hook deny, image error, `spawn_blocking` panic, `submit_parts` error) | `effects/mod.rs` always returns `TaskResult::PromptResponse { prompt_id: Some(pid), result: Err(..) }`. `handle_prompt_response` finalizes `TurnSubmitting` (restoring `failed_draft`) or retires an optimistic queue echo + syncs QueuePane. |
| Slow `UserPromptSubmit` hook (>2s) | Stays cleanly in `TurnSubmitting` until hook resolves (`TurnStarted` / `QueueUpdated` on allow, `PromptResponse(Err)` on deny). Eliminates v2's false 2s `"Status unconfirmed…"` banner. |
| Cancel during `TurnSubmitting` before `InputIntentCheckpointed` finishes (cancel-vs-checkpoint race, both arrival orders) | `TaskResult::InputIntentCheckpointed` (`Ok(())`) checks that `SendPrompt`/`SendPromptBlocks` is still either an active `TurnSubmitting` owner (`current_prompt_id == Some(prompt_id)`) or an unconfirmed `server_queue` echo before emitting `Effect::ReadyInputIntent`. If `state.is_cancelling()` for `prompt_id`, it aborts dispatch, restores any stashed withdrawal draft (or finalizes cancelled), and returns to `Idle`; if already settled/superseded, it silently drops the zombie send. `Err` also retires any unconfirmed `server_queue` echo and clears `TurnCancelling`. |
| Cancel during `TurnSubmitting` (after `ReadyInputIntent`, before Solaris turn exists) or cancel racing turn completion / `cancel_turn_for` error | `Effect::CancelTurn` carries `(agent_id, binding_epoch, prompt_id)`. After `rt.cancel_turn_for(...)`, it queries `rt.query_prompt_status_for(sid, prompt_id)` once and returns `TaskResult::TurnCancelResolved { agent_id, session_id, binding_epoch, prompt_id, error, status }`. Only `(None, Some(Running))` defers to the lossless `TurnCancelled`/`TurnCompleted` stream; `(_, Some(Terminal))` always finalizes immediately via first-wins (so repeated Ctrl+C or a missed terminal never hangs in `TurnCancelling`), `(_, Some(Queued))` resets to `Idle`, `(_, Some(Absent) | None)` finalizes as cancelled, and `(Some(err), Some(Running))` reverts `TurnCancelling -> TurnRunning` with a toast so the user can retry. |
| `withdraw_prompt_for` fails (e.g., cancelled turn then rewind failed while `TurnCancelled` was suppressed by `is_withdrawing_prompt()`) | `effects/mod.rs` queries `fallback_status = rt.query_prompt_status_for(Some(&session_id.0), Some(&prompt_id))` on `Err` and attaches it to `TaskResult::PromptWithdrawalComplete`. `finish_prompt_withdrawal` uses `fallback_status` to finalize `Terminal`/`Absent`/`None`, reset `Queued` to `Idle`, or revert `Running` to `TurnRunning`. |
| Solaris `WatchStream` `slow-observer` reconnect drops a terminal event and emits `RuntimeEvent::Snapshot` | (a) `hydrate_child_subagent_from_snapshot` checks `authoritative_snapshot && refreshed.finished` and settles any stuck busy `child_view` (`finish_turn` + `mark_turn_finished` + `finish_all_running`). (b) On live `same_session && !replay && !agent.session.state.is_idle()`, `RuntimeEvent::Snapshot` queues a single binding-checked `Effect::ReconcileTurnOnSnapshot { agent_id, session_id, binding_epoch, prompt_id }`, returning `TaskResult::TurnReconciled { ..., status }`. `TurnReconciled` validates `(agent_id, session_id, binding_epoch, current_prompt_id)` and adopts `Running`, clears `TurnSubmitting` on `Queued`, finalizes `Terminal` (via first-wins finalizer), settles `TurnCancelling` on `Absent`/`None`, and avoids killing a running local bash turn on `Absent` or a slow hook during `TurnSubmitting`. |

### Removed v2 Artifacts
- `Effect::QueryPromptStatus`, `TaskResult::PromptStatusResolved`, `PromptStatusWire` (`actions.rs`, `effects/mod.rs`, `task_result.rs`).
- `response_control_epoch = Some("in-process")`, `observation_source = Some("runtime")`, `AgentSession::prompt_status_control_epoch`.
- `STATUS_RPC_TARGETS`, `prompt_status_rpc_in_flight`, `status_rpc_capacity_available` (`effects/helpers.rs`).
- `AgentSession` watchdog fields (`prompt_status_query_for`, `prompt_status_query_generation`, `prompt_status_retry_at`, `prompt_status_waiting_reason`, `last_prompt_event_at`, `last_status_observed_at`) and `note_live_turn_activity` (`runtime_handler.rs`).
- All timer polling constants & logic in `dispatch/turn.rs`.

### Wave 1 File-Boundary Coordination (`event_loop.rs`)
Because `crates/codegen/pager/src/app/root/event_loop.rs` is owned by `@event-reliability` in Wave 1 and calls `dispatch::next_prompt_watchdog_deadline` (`:1317`) and `dispatch::poll_stalled_prompt_submissions` (`:1459, :1716`), `dispatch/turn.rs` retains two 1-line inert `None`-returning compatibility shims (`next_prompt_watchdog_deadline` -> `None`, `poll_stalled_prompt_submissions` -> `None`) with zero timers armed, documented for removal alongside those 3 call sites at Wave 1 integration.
