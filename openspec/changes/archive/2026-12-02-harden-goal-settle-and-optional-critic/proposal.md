# Proposal: Harden Goal Settle Policy and Add Optional Fail-Open Critic

## Why
Audit of `build_root_goal_settle_policy` and `spawn_watch_driver` in `crates/grow-runtime/src/controller.rs` exposed three concrete Goal reliability bugs:
1. `build_root_goal_settle_policy` invokes `evaluate_idle_continuation` even when `ctx.bounce_count >= ctx.max_settle_bounces`, double-counting `continuation_turns_used` when Solaris forces `Settle` and the idle handler immediately evaluates continuation again.
2. `build_root_goal_settle_policy` passes hardcoded `session_total_tokens = 0` (completely bypassing `token_budget` enforcement inside settle bounces) and both settle & idle handlers pass hardcoded `last_turn_made_progress = true` (disabling consecutive stall detection).
3. When a model prematurely marks a Goal `Completed`, Grow has no opt-in, zero-mutation verification step to audit whether fresh workspace/test evidence actually backs the completion claim.

## What Changes
- **Harden `build_root_goal_settle_policy` & `spawn_watch_driver`**:
  - Short-circuit with `Settle` when `ctx.bounce_count >= ctx.max_settle_bounces` without mutating `GoalState`.
  - Read real cumulative session tokens via `gate.session_weak` (`parse_solaris_total_tokens`).
  - Track real root tool/progress activity (`root_tool_activity_seq` / `last_seen_goal_activity_seq` on `LiveToolGateState`) so consecutive prose-only turns genuinely increment `consecutive_stalls` and block after 3 stalled turns.
- **Optional Fail-Open Goal Completion Critic (`ctx.probe()`)**:
  - Add opt-in `[goal].verify_completion = false` (`GROW_GOAL_VERIFY_COMPLETION`) in `RuntimeConfig`.
  - When enabled and a Goal transitions to `Completed` on `ctx.bounce_count == 0` (with `bounce_count < max_settle_bounces` and empty draft queue), run a single bounded-timeout (`12s`), same-model (`model = None` for 100% prefix KV cache parity), strictly fail-open `ctx.probe()` completion audit.
  - Only reopen the Goal (`Active`) and bounce once (`SettleDecision::Continue`) if the critic returns valid JSON with `verified == false` and concrete `missing_evidence`; timeout/error/malformed JSON always fail-open to `Settle`. Explicitly NO `SidebandCommit`.

## Impact
- `crates/grow-runtime/src/{config.rs, tools.rs, goal.rs, controller.rs}`
- `docs/architecture/README.md`, `crates/grow-runtime/README.md`
