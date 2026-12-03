## ADDED Requirements

### Requirement: Behavior transitions enforce runtime mutual-exclusion and pause active Goals
The runtime controller SHALL reject switching into `Plan` or `Goal` while any Rhai Workflow run is active, SHALL reject switching away from `Plan` while a `PlanApproval` interaction is pending on `"main"`, and SHALL pause an `Active` `GoalState` when committing a switch away from `BehaviorId::Goal`. Calling `create_goal` SHALL enforce the same runtime guards and synchronize session behavior to `BehaviorId::Goal`. Executing `/goal set` or `/goal resume` on an idle root conversation SHALL wake `"main"` to pursue the objective without requiring an extra user prompt, and Pager SHALL display the runtime rejection reason carried in host slash command errors.

#### Scenario: Running workflow blocks switching into Plan or Goal
- **WHEN** a Rhai Workflow run is active and the user requests switching Behavior to `Plan` or `Goal` (or invokes `create_goal`)
- **THEN** the runtime rejects the switch with an actionable error and publishes a versioned `BehaviorAvailability` marking `Plan` and `Goal` unavailable until the workflow settles

#### Scenario: Pending Plan approval blocks switching away from Plan
- **WHEN** a `PlanApproval` interaction is pending on `"main"` and the user requests switching to any Behavior other than `Plan`
- **THEN** the runtime rejects the switch and publishes a versioned `BehaviorAvailability` marking non-`Plan` behaviors unavailable until the approval is resolved

#### Scenario: Leaving Goal behavior pauses an Active Goal
- **WHEN** the session is in `BehaviorId::Goal` with an `Active` Goal and switches to `Normal` (or another non-`Goal` Behavior)
- **THEN** the runtime pauses the Goal, persists the paused state, emits `GoalUpdated` and `BehaviorAvailabilityChanged`, and suppresses further automatic Goal continuation

#### Scenario: Idle /goal set and /goal resume wake the root conversation
- **WHEN** `"main"` is idle and the user executes `/goal set <objective>` or `/goal resume`
- **THEN** the runtime switches to `BehaviorId::Goal`, persists the `Active` Goal, and posts a waking `"goal"` event so execution begins immediately without another user message

#### Scenario: Persistent subagent settles when returning to idle
- **WHEN** a persistent child conversation completes its turn and transitions to `lifecycle = "idle"` (or is loaded from a snapshot in `"idle"` state)
- **THEN** Pager marks the subagent finished and clears running indicators while allowing subsequent `TurnStarted` events to reactivate it
