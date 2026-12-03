## ADDED Requirements

### Requirement: Goal preserves Orchestrator behavior while enforcing Goal settle policy
Activating or resuming a Goal while the session is in `Orchestrator` behavior SHALL preserve `BehaviorId::Orchestrator`, its coordinator instructions, and its restricted non-mutating toolset (extended with `get_goal` and `update_goal`) while applying Solaris `settlePolicy = "goal"` and `allowAskUser = false`. Switching between `Goal` and `Orchestrator` SHALL NOT pause an active Goal.

#### Scenario: Running /goal set in Orchestrator keeps Orchestrator tools and prompt
- **WHEN** a session in `BehaviorId::Orchestrator` executes `/goal set <objective>` or `create_goal`
- **THEN** the session retains `BehaviorId::Orchestrator` and its coordinator toolset (including `get_goal` and `update_goal`, excluding direct file-mutation tools), activates `GoalState`, and applies Solaris `settlePolicy = "goal"`.

#### Scenario: Switching away from Orchestrator+Goal to Normal pauses the active Goal
- **WHEN** a session with an active Goal switches behavior to `Normal`, `Plan`, or `Workflow`
- **THEN** the active Goal pauses and Solaris `settlePolicy` returns to `"default"`.

### Requirement: Live Goal usage accounting updates across steps and projects into TUI
`GoalState` SHALL record `created_at`, `updated_at`, baseline session usage, and live Goal-window token breakdown (`total_tokens`, `input_cache_hit_tokens`, `input_cache_miss_tokens`, `input_unclassified_tokens`, `output_tokens`) across root, child conversations, and sidebands. Runtime SHALL emit updated Goal usage and context budget during multi-step Goal turns rather than only on final `turn_completed`.

#### Scenario: Long single-turn Goal updates token and cache statistics live
- **WHEN** an active Goal executes multiple LLM steps and tool batches before `turn_completed`
- **THEN** `GoalState.usage`, `GoalState.updated_at`, `RuntimeEvent::GoalUpdated`, `RuntimeEvent::UsageUpdated`, and `RuntimeEvent::ContextUpdated` reflect cumulative Goal-window input, cache-hit, cache-miss, and output counts instead of staying at zero.
