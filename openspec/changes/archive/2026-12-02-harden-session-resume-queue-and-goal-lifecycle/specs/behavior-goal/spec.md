## ADDED Requirements

### Requirement: Goal lifecycle pauses on root turn failure, persists state durably, and measures Goal-window token budget
An active Goal MUST automatically pause when the root turn fails, durably persist state transitions across settle and idle boundaries, and enforce `token_budget` against tokens consumed since the Goal was created rather than prior session usage.

#### Scenario: Root turn failure pauses active Goal before idle continuation
- **WHEN** a root `turn_failed` event arrives while an active `GoalState` is present
- **THEN** the Goal transitions to `Paused` with the failure summary, persists `meta.goal_state`, emits `GoalUpdated`, and subsequent `idle` transitions do not trigger continuation turns

#### Scenario: Goal token budget tracks spend relative to Goal creation baseline
- **WHEN** a session already consumed 10,000 tokens before creating a Goal with `token_budget = 2,000`
- **THEN** `evaluate_idle_continuation` continues while total session tokens are 11,000 (1,000 spent in Goal window) and pauses once total session tokens reach 12,000 (2,000 spent in Goal window)

#### Scenario: Settle and idle Goal state mutations persist to session metadata
- **WHEN** a Goal increments `continuation_turns_used`, records stalls, or auto-pauses/blocks at settle or idle boundaries
- **THEN** the updated `GoalState` is written to session metadata so `--resume` restores the exact status and counters
