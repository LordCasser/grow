## ADDED Requirements

### Requirement: Submitting a user prompt in Goal behavior activates the Goal immediately
When a root user prompt with non-empty text is admitted for execution while the effective session Behavior is `BehaviorId::Goal` (including immediately after switching from `Orchestrator` or another Behavior, or when a queued draft drains right after a staged mid-turn switch to `Goal` flushes at idle), and the session has no unfinished Goal (`goal_state` is `None` or `GoalStatus::Completed`), `grow-runtime` SHALL immediately bootstrap an `Active` `GoalState` using the trimmed prompt text as its objective and current cumulative session usage as its baseline, persist `meta.goal_state`, and emit `RuntimeEvent::GoalUpdated` before submitting the turn for model inference. Existing `Active`, `Paused`, or `Blocked` Goals SHALL remain untouched so manual user prompts never silently overwrite or restart a paused or blocked Goal.

#### Scenario: Switching from Orchestrator to Goal and submitting the next prompt
- **WHEN** a session switches from `BehaviorId::Orchestrator` to `BehaviorId::Goal` with no active Goal and the user submits a non-empty prompt
- **THEN** `GoalState` becomes `Active` with that prompt as `objective`, `meta.goal_state` is persisted, `RuntimeEvent::GoalUpdated(Some(goal))` is emitted before model inference begins, and both the top Goal status header bar and `get_goal`/`/goal status` reflect the active Goal immediately without waiting for the model to call `create_goal`

#### Scenario: Submitting a prompt while an existing Goal is Paused
- **WHEN** a session in `BehaviorId::Goal` already holds a `Paused` Goal and the user submits a plain prompt
- **THEN** the existing `Paused` Goal and its accumulated usage remain preserved untouched until explicit `/goal resume` or `/goal set`
