# Proposal: Consolidate Pager Queue Projection and Retire v2 Prompt Watchdog

## Why

1. **Redundant server-queue mirrors in Pager**:
   Even after unifying `DraftQueueItem.id == client prompt_id` and clearing optimistic echoes on `QueueUpdated` / `UserPromptAccepted`, Pager still mirrors server queue state across 4 separate structures:
   - `AppView::shared_prompt_queues: HashMap<String, Vec<DraftQueueItem>>`
   - `AppView::optimistic_prompt_echoes: HashMap<String, Vec<DraftQueueItem>>`
   - `AgentSession::shared_queue: Vec<DraftQueueItem>`
   - `AgentSession::optimistic_queue_ids: HashSet<String>`

   `AppView`'s two hash maps are write-only shadows (never read by Dashboard or cross-view flows; every session bind/load/resync hydrates directly from `SessionRuntimeSnapshot`). Keeping four mirrors forces every push, retirement, snapshot, and failure path to manually synchronize multiple structures and caused stale echoes across session rebinds and snapshots.

2. **Obsolete v2 external-daemon polling watchdog and synthetic control-epoch stubs**:
   Grow v3 runs `grow-runtime` in-process (and Wave 1 `@event-reliability` guarantees non-droppable delivery for all control/lifecycle events). Yet Pager still runs the v2 remote-daemon polling watchdog (`poll_stalled_prompt_submissions` on 2s submit / 2s cancel / 30s running timers, `Effect::QueryPromptStatus`, `TaskResult::PromptStatusResolved`, `STATUS_RPC_TARGETS` concurrency registry, `PromptStatusWire` remote error variants, and the synthetic `response_control_epoch: Some("in-process")` + `observation_source: Some("runtime")` stub).
   - During legitimate slow `UserPromptSubmit` hooks (>2s), the 2s submit watchdog fires `Absent` and surfaces false `"Prompt status is not confirmed; the turn remains open."` / `"Status unconfirmed…"` banners.
   - Meanwhile, genuine in-process edge cases—such as cancelling during `TurnSubmitting` or after a turn already ended (`TaskResult::CancelComplete` was a no-op and `CancelTurn` error returned `InteractionResolved` without settling `TurnCancelling`), a failed `withdraw_prompt_for` after cancellation succeeded, or a `WatchStream` `slow-observer` `RuntimeEvent::Snapshot` missing a root/child terminal—should be handled deterministically at their exact event/completion boundaries rather than by blind periodic polling.

## What Changes

1. **Single per-session `ServerQueueProjection` in `AgentSession`**:
   - Replace `app.shared_prompt_queues`, `app.optimistic_prompt_echoes`, `agent.session.shared_queue`, and `agent.session.optimistic_queue_ids` (+ `send_now_awaiting_confirm`) with one minimal `ServerQueueProjection` struct on `AgentSession`.
   - Maintain merged server-then-unconfirmed items keyed by `prompt_id`, a thin `unconfirmed_ids: HashSet<String>`, and `send_now_awaiting_confirm: Option<String>` in one place.
   - Clear `server_queue` deterministically on session rebind (`bind_session_id` / `unbind_session_id`), replay (`begin_replay_window`), and authoritative `Snapshot` (while resolving any matched parked Send-Now on same-session live snapshots).
   - Preserve all existing behavior: QueuePane hold/edit/save/cancel, parked Send-Now auto-dispatch on confirming `QueueUpdated`, local `pending_prompts` FIFO ordering for images/`!bash`/`/compact`, and multi-tab session isolation.

2. **Retire v2 `QueryPromptStatus` polling watchdog & `response_control_epoch` stubs, and harden deterministic completion/reconciliation paths**:
   - Remove `Effect::QueryPromptStatus`, `TaskResult::PromptStatusResolved`, `PromptStatusWire`, `response_control_epoch = Some("in-process")`, `STATUS_RPC_TARGETS`, and `AgentSession`'s watchdog fields (`prompt_status_query_*`, `prompt_status_retry_at`, `prompt_status_control_epoch`, `prompt_status_waiting_reason`, `last_prompt_event_at`, `last_status_observed_at`).
   - Make `Effect::CancelTurn` carry `(agent_id, binding_epoch, prompt_id)` and resolve deterministically via `TaskResult::TurnCancelResolved` (handling cancel during `TurnSubmitting`, cancel racing turn completion, and `cancel_turn_for` errors without hanging in `TurnCancelling` or reverting to `TurnRunning` if cancel genuinely failed while active).
   - Attach `fallback_status: Option<PromptStatusSnapshot>` on `TaskResult::PromptWithdrawalComplete` error paths so a failed `withdraw_prompt_for` (including cancel-committed-then-rewind-failed) settles immediately instead of stranding in `TurnCancelling`.
   - Reconcile stuck turns deterministically on live `RuntimeEvent::Snapshot` (`slow-observer` / lag recovery): settle finished child views directly from `SubagentEntry.lifecycle`, and emit a single binding-checked `Effect::ReconcileTurnOnSnapshot` (`TaskResult::TurnReconciled`) when an open root turn receives a live `Snapshot`.
   - Leave 1-line inert `None`-returning shims for `next_prompt_watchdog_deadline` and `poll_stalled_prompt_submissions` in `dispatch/turn.rs` while `event_loop.rs` is owned by `@event-reliability` in Wave 1 (to be removed together with `event_loop.rs:1317,1459,1716` at Wave 1 integration).

## Impact

- Crate: `crates/codegen/pager` (no edits to `crates/grow-runtime`, `headless.rs`, `event_loop.rs`, `app/mod.rs`, or root `Cargo.toml`).
- OpenSpec specs updated: `client-surfaces`, `input-admission`.
