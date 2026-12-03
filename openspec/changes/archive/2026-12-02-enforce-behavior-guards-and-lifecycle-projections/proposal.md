# Proposal: Enforce Behavior Guards and Lifecycle Projections

## Why

The Solaris v3 runtime audit and live Magpie behavior tests identified five state-machine and UI-projection gaps across Behavior switching, Goal lifecycle, Workflow runs, and persistent subagents:

1. `switch_behavior` accepts every Behavior unconditionally, allowing switches into `Plan`/`Goal` while a Rhai Workflow is running, allowing switches out of `Plan` while a `PlanApproval` interaction is pending, and leaving an `Active` Goal running when switching away from `Goal`.
2. `build_behavior_availability` is dead code; Pager hardcodes all 5 behaviors as `Available` at revision `0` and overwrites newer projections on `BehaviorChanged`.
3. `/goal set` and `/goal resume` on an idle session do not wake `main` to begin execution, `create_goal` does not synchronize session behavior to `Goal`, and rejected host slash commands display `"Invalid params"` instead of the underlying error detail.
4. Finished/paused/stopped Workflow runs never emit a settlement event to Pager, leaving `WorkflowRunSnapshot` permanently `"active"` and `WorkflowBlock` spinning.
5. Persistent Solaris subagents transition to `lifecycle = "idle"` after finishing a turn, which Pager treats as unfinished, leaking `still running` badges indefinitely.

## What Changes

- Track live `active_workflow_runs` (RAII-guarded) and monotonic `behavior_availability_revision` in `grow-runtime`, enforcing Behavior transition guards and pausing Active Goals when leaving `Goal`.
- Synchronize `create_goal` behavior transitions, auto-wake idle sessions on `/goal set` and `/goal resume`, and preserve host slash command error details in Pager.
- Publish versioned `RuntimeEvent::BehaviorAvailabilityChanged` and snapshot availability; enforce strictly increasing revision checks in Pager.
- Emit `RuntimeEvent::WorkflowSettled` on Workflow completion, failure, pause, or stop and converge `WorkflowRunSnapshot` + `WorkflowBlock` in Pager.
- Converge persistent subagents on child `TurnCompleted` and `lifecycle = "idle"` so finished subagents clear `still running` while allowing later resumption via `TurnStarted`.

## Impact

- Affected specs: `behavior-goal`, `workflow-execution`
- Affected crates: `grow-runtime`, `pager`
