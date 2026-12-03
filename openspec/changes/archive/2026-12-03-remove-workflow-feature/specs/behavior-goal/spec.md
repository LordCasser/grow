# behavior-goal Specification Delta

## REMOVED Requirements

### Requirement: Behavior transitions enforce runtime mutual-exclusion and pause active Goals
**Reason**: Rhai Workflow is removed from Grow v3, so the workflow mutual-exclusion scenario no longer applies; Plan approval lock, Goal pause, idle Goal wakeup, and persistent subagent settlement rules continue under `Behavior transitions enforce Plan approval lock and pause active Goals`.
**Migration**: Replace with `Behavior transitions enforce Plan approval lock and pause active Goals`.

## ADDED Requirements

### Requirement: Behavior transitions enforce Plan approval lock and pause active Goals
The runtime controller SHALL reject switching away from `Plan` while a `PlanApproval` interaction is pending on `"main"`, and SHALL pause an `Active` `GoalState` when committing a switch away from `BehaviorId::Goal` (except when switching between `Goal` and `Orchestrator`). Calling `create_goal` SHALL enforce the same runtime guards and synchronize session behavior to `BehaviorId::Goal` (preserving `BehaviorId::Orchestrator` when already active). Executing `/goal set` or `/goal resume` on an idle root conversation SHALL wake `"main"` to pursue the objective without requiring an extra user prompt, and Pager SHALL display the runtime rejection reason carried in host slash command errors.

#### Scenario: Pending Plan approval blocks switching away from Plan
- **WHEN** a `PlanApproval` interaction is pending on `"main"` and the user requests switching to any Behavior other than `Plan`
- **THEN** the runtime rejects the switch and publishes a versioned `BehaviorAvailability` marking non-`Plan` behaviors unavailable until the approval is resolved

#### Scenario: Leaving Goal behavior pauses an Active Goal
- **WHEN** the session is in `BehaviorId::Goal` with an `Active` Goal and switches to `Normal` or `Plan`
- **THEN** the runtime pauses the Goal, persists the paused state, emits `GoalUpdated` and `BehaviorAvailabilityChanged`, and suppresses further automatic Goal continuation

#### Scenario: Idle /goal set and /goal resume wake the root conversation
- **WHEN** `"main"` is idle and the user executes `/goal set <objective>` or `/goal resume`
- **THEN** the runtime switches to `BehaviorId::Goal`, persists the `Active` Goal, and posts a waking `"goal"` event so execution begins immediately without another user message

#### Scenario: Persistent subagent settles when returning to idle
- **WHEN** a persistent child conversation completes its turn and transitions to `lifecycle = "idle"` (or is loaded from a snapshot in `"idle"` state)
- **THEN** Pager marks the subagent finished and clears running indicators while allowing subsequent `TurnStarted` events to reactivate it

## MODIFIED Requirements

### Requirement: Goal preserves Orchestrator behavior while enforcing Goal settle policy
Activating or resuming a Goal while the session is in `Orchestrator` behavior SHALL preserve `BehaviorId::Orchestrator`, its coordinator instructions, and its restricted non-mutating toolset (extended with `get_goal` and `update_goal`) while applying Solaris `settlePolicy = "goal"` and `allowAskUser = false`. Switching between `Goal` and `Orchestrator` SHALL NOT pause an active Goal.

#### Scenario: Running /goal set in Orchestrator keeps Orchestrator tools and prompt
- **WHEN** a session in `BehaviorId::Orchestrator` executes `/goal set <objective>` or `create_goal`
- **THEN** the session retains `BehaviorId::Orchestrator` and its coordinator toolset (including `get_goal` and `update_goal`, excluding direct file-mutation tools), activates `GoalState`, and applies Solaris `settlePolicy = "goal"`.

#### Scenario: Switching away from Orchestrator+Goal to Normal pauses the active Goal
- **WHEN** a session with an active Goal switches behavior to `Normal` or `Plan`
- **THEN** the active Goal pauses and Solaris `settlePolicy` returns to `"default"`.
