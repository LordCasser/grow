# Verification: `harden-goal-settle-and-optional-critic`

## Automated Test & Build Results

| Command | Result |
| --- | --- |
| `cargo test --offline -p tool-types --lib` | `162 passed; 0 failed` |
| `cargo test --offline -p grow-runtime --lib` | `63 passed; 0 failed` (including `goal::tests::goal_critic_verdict_parses_strictly_and_fails_open`, `controller::tests::goal_settle_enforces_real_budget_stalls_bounce_cap_and_fail_open_critic`) |
| `cargo test --offline -p pager --lib -- behavior dashboard runtime_handler status_blocks permission_view tasks limits modals headless` | `858 passed; 0 failed; 2 ignored` |
| `cargo test --offline -p pager-minimal --lib -- --test-threads=1` | `105 passed; 0 failed` |
| `cargo test --offline -p cli --bin grow` | `2 passed; 0 failed` |
| `cargo build --offline --bin grow` | `Finished dev profile` (exit 0) |

## Behavioral Spot Checks

1. `build_root_goal_settle_policy` short-circuits to `SettleDecision::Settle` when `ctx.bounce_count >= ctx.max_settle_bounces` without mutating `GoalState` (eliminating `continuation_turns_used` double-counting with the idle handler).
2. Real cumulative token usage (`session.usage(None, None)` via `gate.session_weak` -> `parse_solaris_total_tokens`) triggers `GoalStatus::Paused` inside `goal_settle` when `token_budget` is reached (`Scenario A`).
3. Real root tool/progress tracking (`LiveToolGateState::root_tool_activity_seq` / `consume_goal_progress`) transitions prose-only loops to `GoalStatus::Blocked` after 3 consecutive stalls (`Scenario B`, `continuation_turns_used == 2`, zero double-count).
4. Optional `[goal].verify_completion = true` (default `false`) runs a single-bounce (`bounce_count == 0`), same-model (`model = None` for 100% prefix KV cache parity), 12s-timeout read-only `ctx.probe()` completion audit (`Scenario C`: reopens `Active` on `verified: false` with concrete `missing_evidence`, `probe_calls == 1`; `Scenario D`: strict fail-open to `Settle` preserving `Completed` on provider error). Zero `SidebandCommit`.
