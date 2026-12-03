## Tasks

### 1. Harden Goal Settle Policy & Real Progress/Budget Enforcement (`grow-runtime`)
- [x] 1.1 Add `goal_verify_completion` (`[goal].verify_completion`, default `false`) to `RuntimeConfig` (`config.rs`) and add `root_tool_activity_seq`, `last_seen_goal_activity_seq`, and `goal_verify_completion` atomics + helpers to `LiveToolGateState` (`tools.rs`), wiring activity ticks on `"main"` tool execution and WatchStream completion.
- [x] 1.2 Fix `build_root_goal_settle_policy` and `spawn_watch_driver` (`controller.rs`) to short-circuit cleanly at `ctx.bounce_count >= ctx.max_settle_bounces` without mutating `GoalState`, read real cumulative session tokens via `gate.session_weak`, and pass real `gate.consume_goal_progress()` into `evaluate_idle_continuation`.

### 2. Optional Fail-Open Goal Completion Critic (`grow-runtime`)
- [x] 2.1 Implement `GoalCriticVerdict`, `parse_goal_critic_verdict`, and bounded-timeout (`12s`), same-model, strictly fail-open `evaluate_goal_completion_critic` helper in `crates/grow-runtime/src/goal.rs`, and wire it into `build_root_goal_settle_policy` (strictly gated on `goal_verify_completion && goal.status == Completed && ctx.bounce_count == 0 && ctx.bounce_count < ctx.max_settle_bounces`, zero `SidebandCommit`).

### 3. Tests, Docs & Archival
- [x] 3.1 Add unit tests covering bounce-cap no-double-count, real token budget & stall enforcement inside `build_root_goal_settle_policy`, critic JSON parsing, fail-open timeout/error behavior, and single-bounce completion reopen.
- [x] 3.2 Update `docs/architecture/README.md` and `crates/grow-runtime/README.md`, run full workspace verification (`tool-types`, `grow-runtime`, `pager`, `pager-minimal`, `cli`, `cargo build --bin grow`), record `verification.md`, validate, and archive.
