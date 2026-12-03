# Design: Harden Goal Settle Policy and Optional Fail-Open Critic

## 1. Real Token Budget, Real Stall Progress & Zero Double-Counting
- **Bounce Cap Short-Circuit**:
  - Inside `build_root_goal_settle_policy`, immediately after `Stop` hooks and draft-queue precedence checks, if `ctx.bounce_count >= ctx.max_settle_bounces`, return `Ok(SettleDecision::Settle { normalized_output: None })` BEFORE touching `goal_state`. This eliminates double-counting `continuation_turns_used` between the final capped settle bounce and the subsequent `Idle` handler.
- **Real Cumulative Token Accounting**:
  - Pass `gate: Arc<LiveToolGateState>` into `build_root_goal_settle_policy`.
  - Read `spent_tokens = gate.session_weak.read().upgrade().and_then(|s| s.usage(None, None).ok()).map(|u| parse_solaris_total_tokens(&u)).unwrap_or(0)` and supply `spent_tokens` to `evaluate_idle_continuation`.
- **Real Root Progress Tracking**:
  - Add `root_tool_activity_seq: AtomicU64` and `last_seen_goal_activity_seq: AtomicU64` to `LiveToolGateState`.
  - Add `LiveToolGateState::note_root_activity(&self)` (increments `root_tool_activity_seq`) and `LiveToolGateState::consume_goal_progress(&self) -> bool` (atomically compares `root_tool_activity_seq` against `last_seen_goal_activity_seq` and advances `last_seen_goal_activity_seq`, returning `true` iff `cur > prev`).
  - Call `gate.note_root_activity()` whenever `"main"` executes a tool in `wrap_native_tool`, `wrap_mcp_tool`, `worktree_land`, or receives `tool_call_completed` for `"main"` in `WatchStream`, and reset `last_seen_goal_activity_seq` to current `root_tool_activity_seq` whenever a Goal is newly started/restarted (`create_goal` / `goal_start_for` / `goal_resume_for`).
  - Pass `gate.consume_goal_progress()` into `evaluate_idle_continuation` in both `build_root_goal_settle_policy` and `spawn_watch_driver`.

## 2. Optional Fail-Open Goal Completion Critic (`ctx.probe()`)
- **Configuration**:
  - `RuntimeConfig::goal_verify_completion: bool` (default `false`), parsed from `[goal].verify_completion` or `GROW_GOAL_VERIFY_COMPLETION`.
  - Stored in `LiveToolGateState::goal_verify_completion: AtomicBool` so live hot-reloads update open sessions immediately without restarting.
- **Strict Execution Guards** (in `build_root_goal_settle_policy`):
  - Only runs when:
    1. `gate.goal_verify_completion.load(Ordering::Relaxed)` is `true`
    2. `goal.status == GoalStatus::Completed`
    3. `ctx.bounce_count == 0 && ctx.bounce_count < ctx.max_settle_bounces`
    4. `!*ctx.cancel.borrow()`
    5. `draft_queue` is empty
- **Probe Invocation (`goal::run_goal_completion_critic`)**:
  - Builds `SettleProbeOptions`:
    - `model: None` (reuses exact active model to preserve 100% prefix KV cache)
    - `tools_mode: SidebandToolsMode::Inherit`
    - `max_output_tokens: Some(512)`
    - `output_schema`: strict object `{ "verified": boolean, "missing_evidence": string }`
  - Wraps `ctx.probe(opts)` inside `tokio::time::timeout(Duration::from_secs(12), ...)`.
  - **Strict fail-open**: timeout, `Err(_)`, cancelled token, malformed/missing JSON, or `verified == true` returns `GoalCriticVerdict::Accept` → `Ok(SettleDecision::Settle { normalized_output: None })`.
  - Only `verified == false` with non-empty trimmed `missing_evidence` returns `GoalCriticVerdict::NeedsEvidence(reason)`:
    - Reopens `goal.status = GoalStatus::Active` (preserving `continuation_turns_used` and criteria), publishes `RuntimeEvent::GoalUpdated`, and returns `Ok(SettleDecision::Continue { feedback, source: Some("goal:critic".to_owned()) })`.
    - Because `ctx.bounce_count` becomes `1` on the next settle, the critic will NEVER bounce more than once per turn.
  - Explicitly does NOT use `SidebandCommit` or write synthetic conversation memory.
