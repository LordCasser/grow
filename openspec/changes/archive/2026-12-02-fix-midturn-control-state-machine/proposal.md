# Proposal: Fix Mid-Turn Control State Machine

## Why

Live end-to-end tests against `magpie/glm-5.3-flash` and `magpie/glm-5.4` plus static audit of `grow-runtime` revealed three P0/P1 defects in session control transitions (`switch_model`, `switch_agent`, `switch_behavior`):

1. **Phantom turns on mid-turn switches**: Calling `session.directive("followUp", ...)` without a message while `main` is active queues a binding-only `PendingDirective` that Solaris drains by starting an unwanted empty LLM turn (`[user, assistant, tool, assistant, assistant]`). Issuing both `/agent` and `/model` mid-turn spawns two consecutive phantom turns.
2. **State desynchronization on `Esc` cancel**: `grow-runtime` eagerly mutates `current_model` / `active_agent` / `behavior`, persists `session:meta`, and emits `ModelChanged`/`AgentChanged`/`BehaviorChanged` while the Solaris `followUp` directive is still queued. Cancelling the active turn (`cancel` with default `reclaim_queued_inputs = true`) drops the queued directive in Solaris while Grow's metadata and Pager UI permanently report the new binding.
3. **Concurrent control races**: `switch_model_for`, `switch_agent_for`, and `switch_behavior_for` execute concurrently in separate `tokio::spawn` tasks with no per-session serialization mutex or sequence watermark, allowing `/agent` to race past `Orchestrator` lock checks, agent frontmatter `effort` to overwrite concurrent explicit model switches, and older tasks to overwrite newer rapid switches (ABA).

## What Changes

- Add a per-session `control_mutex` and `PendingControlUpdates` staging slot on `ActiveSessionState` in `crates/grow-runtime/src/controller.rs`, plus per-domain monotonic sequence watermarks to discard superseded out-of-order control tasks.
- Unify model, agent, and behavior directive commits into one serialized commit path:
  - When root conversation `main` is **idle**, validate and commit immediately via one Solaris `followUp` directive, update state/meta, and emit authoritative `RuntimeEvent`s.
  - When root conversation `main` is **active**, validate immediately against effective (including staged) state and stage the target in `PendingControlUpdates` without sending a premature binding-only `followUp` or mutating committed `session:meta` prematurely.
- Automatically flush and coalesce all staged `PendingControlUpdates` (model + effort + agent + behavior) into one atomic idle `followUp` directive when `main` transitions to `idle` (normal completion, turn failure, or `Esc` cancel) — strictly before `DraftQueue` drain, `Goal` continuation, or any subsequent `submit_prompt_for` submission.
- Wire Pager's `Effect::SwitchModel`, `Effect::SwitchAgent`, and `Effect::SwitchBehavior` to pass monotonic control sequence order and surface `ControlRpcOutcome::Superseded` when an older spawned task arrives after a newer same-domain request.

## Impact

- `crates/grow-runtime/src/controller.rs`
- `crates/codegen/pager/src/app/root/effects/mod.rs`
- Unit & integration tests in `crates/grow-runtime/src/controller.rs`
