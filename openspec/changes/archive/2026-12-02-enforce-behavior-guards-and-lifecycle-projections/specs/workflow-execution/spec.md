## ADDED Requirements

### Requirement: Workflow settlement converges active run tracking and client projections
When a Rhai Workflow run finishes, fails, pauses, awaits user input, exceeds budget, or is stopped/cancelled, the workflow host SHALL decrement the active workflow run counter at most once per execution epoch, emit `RuntimeEvent::WorkflowSettled`, and publish an updated versioned `BehaviorAvailability`. Pager SHALL update the matching `WorkflowRunSnapshot` and `WorkflowBlock` out of active/running state and stop scrollback spinner tracking.

#### Scenario: Completed or stopped workflow clears running indicators and unlocks Plan/Goal
- **WHEN** an active Rhai Workflow run completes naturally or is paused/stopped via `ControlRun`
- **THEN** `active_workflow_runs` returns to zero without double-decrementing, `RuntimeEvent::WorkflowSettled` transitions Pager's `WorkflowRunSnapshot` and `WorkflowBlock` to their settled status with scrollback running cleared, and a higher-revision `BehaviorAvailabilityChanged` re-enables `Plan` and `Goal`
