# Design: Serialized & Idle-Coalesced Session Control State Machine

## Architectural Decisions

### 1. Single Serialized Control Domain on `ActiveSessionState`
Add three lightweight fields to `ActiveSessionState`:
- `control_mutex: AsyncMutex<()>` — serializes all root binding mutations (`switch_model`, `switch_agent`, `switch_behavior`, idle flush, `PlanApproval` immediate unlock, and idle pre-flush in `submit_prompt_for`).
- `pending_controls: parking_lot::Mutex<PendingControlUpdates>` — latest-wins staging per domain (`model`, `agent`, `behavior`) while `main` is active.
- `control_watermarks: parking_lot::Mutex<ControlWatermarks>` — optional `(generation, sequence)` per domain so out-of-order `tokio::spawn` control tasks return `Superseded` instead of overwriting a newer intent.

### 2. Unified Atomic Commit (`commit_control_updates_locked`)
All three control entrypoints (`switch_model`, `switch_agent`, `switch_behavior`) and the idle flusher share one commit function while holding `control_mutex`:
- Computes effective `(model, effort, agent, behavior, plan_approved)` from committed state overlaid with the updates being committed.
- When `agent` frontmatter specifies `effort`: applies only when `updates.model` is `None` (so an explicit concurrent `/model` choice is never clobbered by agent frontmatter) and the effective model supports that effort.
- Renders system prompt & tool allowlist once for `(effective_agent, effective_behavior, plan_approved)` whenever either `agent` or `behavior` changed.
- Emits one atomic `session.directive(control, actions, opts)` (`control = "followUp"` at idle, or `"steer"` only for `PlanApproval` mid-turn write unlock).
- Persists `session:meta` and emits authoritative `RuntimeEvent::{BehaviorChanged, AgentChanged, ModelChanged}` **only after** Solaris commits the directive.

### 3. Idle-Boundary Flush Ordering & `Esc` Cancel Durability
- `watch_task` is stored in `parking_lot::Mutex<Option<JoinHandle<()>>>` and spawned right after `Arc::new(ActiveSessionState { ... })` with a `Weak<ActiveSessionState>` handle (no reference cycle).
- On `conversation_state` with `cid == "main"` and `lifecycle == "idle"`, `watch_driver` runs `flush_pending_controls_if_idle(&state, &event_tx)` **before** draining `DraftQueue` or evaluating `Goal` idle continuation.
- Both `cancel_turn_for` (after `directive("cancel", ...)`) and `submit_prompt_for` (before idle `submit_parts`) also invoke `flush_pending_controls_if_idle` so no timing race can launch the next turn with stale bindings.
- Because staged updates live in Grow's `PendingControlUpdates` rather than Solaris's `PendingDirective` queue, `cancel` (`reclaim_queued_inputs = true`) cannot drop them; as soon as the cancelled turn settles to `idle`, all staged updates apply cleanly and Pager resolves every pending control slot.
