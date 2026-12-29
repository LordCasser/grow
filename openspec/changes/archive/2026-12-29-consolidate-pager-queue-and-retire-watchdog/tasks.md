# Tasks: Consolidate Pager Queue Projection and Retire v2 Prompt Watchdog

## 1. Consolidate Pager Server Queue Projection
- [x] 1.1 Introduce `ServerQueueProjection` in `crates/codegen/pager/src/app/session/mod.rs` replacing `shared_queue`, `optimistic_queue_ids`, and `send_now_awaiting_confirm` on `AgentSession`.
- [x] 1.2 Remove `shared_prompt_queues`, `optimistic_prompt_echoes`, `push_optimistic_prompt_echo`, and `shared_prompt_queue` from `AppView` (`crates/codegen/pager/src/app/root/mod.rs`) and `retire_optimistic_echo` from `dispatch/queue.rs`.
- [x] 1.3 Migrate all Pager queue readers/writers (`runtime_handler.rs`, `dispatch/{queue,prompt,turn}.rs`, `agent_view/{queue,queue_edit,render,session,mod}.rs`, `root/turn_completion.rs`, `status_blocks.rs`, `minimal/api.rs`) to `agent.session.server_queue`, including clearing on `bind_session_id` / `unbind_session_id` / `begin_replay_window`.

## 2. Retire v2 `QueryPromptStatus` Polling Watchdog & `response_control_epoch` Stubs
- [x] 2.1 Remove `Effect::QueryPromptStatus`, `TaskResult::PromptStatusResolved`, `PromptStatusWire`, `response_control_epoch = Some("in-process")`, and `STATUS_RPC_TARGETS` (`actions.rs`, `effects/{mod,helpers}.rs`, `dispatch/task_result.rs`, `session/mod.rs`, `agent_view/session.rs`, `runtime_handler.rs`).
- [x] 2.2 Remove all polling watchdog call sites in `crates/codegen/pager/src/app/root/event_loop.rs` (`next_prompt_watchdog_deadline`, `poll_stalled_prompt_submissions`, `lifecycle_deadline_due`) and delete the retired helpers from `dispatch/turn.rs` and `dispatch/mod.rs`.
- [x] 2.3 Add deterministic completion/event-driven reconciliation:
  - `Effect::CancelTurn` -> `TaskResult::TurnCancelResolved` (handling `TurnSubmitting` cancel, idle/absent cancel, already-terminal race, and cancel errors without hanging in `TurnCancelling`).
  - `TaskResult::PromptWithdrawalComplete` error `fallback_status` reconciliation in `dispatch/turn.rs::finish_prompt_withdrawal`.
  - `TaskResult::InputIntentCheckpointed` cancel-vs-checkpoint race guard (both arrival orders: aborting `ReadyInputIntent` when cancelled mid-checkpoint or already settled, restoring stashed withdrawal drafts, retiring optimistic echoes on error, while allowing valid `TurnSubmitting` and unconfirmed `server_queue` sends) plus `queue_control_reason` alignment (`version_mismatch` / `not_found` / `already_held`).
  - Live `RuntimeEvent::Snapshot` reconciliation: settle finished child views in `hydrate_child_subagent_from_snapshot` and emit one-shot binding-checked `Effect::ReconcileTurnOnSnapshot` -> `TaskResult::TurnReconciled` for an open root turn.

## 3. Regression Tests & Verification
- [x] 3.1 Update existing unit tests affected by removed `shared_prompt_queues`/`optimistic_prompt_echoes` and retired polling watchdog, and add targeted regression tests covering:
  - Consolidated `ServerQueueProjection` (optimistic push, confirming `QueueUpdated`, parked Send-Now, partial confirmation preserving still-unconfirmed tail echoes, retirement on `UserPromptAccepted`/`TurnStarted`/`PromptResponse(Err)`, session rebind/unbind and `/rewind` snapshot clearing).
  - Submission error/hook-deny failure paths (foreground `TurnSubmitting` draft restore + optimistic echo retirement + QueuePane sync) and slow submission staying cleanly in `TurnSubmitting` without spurious watchdog queries.
  - Cancel during `TurnSubmitting` / `TurnCancelling` (`TurnCancelResolved` for `Absent`, `Queued`, `Terminal`, `Running` error revert, stale binding rejection), failed `PromptWithdrawalComplete` with `Terminal`/`Running` fallback status, and both arrival orders of the pre-checkpoint `InputIntentCheckpointed` cancel race.
  - Live `RuntimeEvent::Snapshot` reconciling stuck child views and emitting binding-checked `Effect::ReconcileTurnOnSnapshot` -> `TaskResult::TurnReconciled` (covering `Terminal`, `Queued`, `Running`, `Absent` during `TurnSubmitting`/bash turn, and stale `binding_epoch` rejection).
- [x] 3.2 Run `cargo test -p pager --lib` and `openspec validate --all --strict --no-interactive`.
