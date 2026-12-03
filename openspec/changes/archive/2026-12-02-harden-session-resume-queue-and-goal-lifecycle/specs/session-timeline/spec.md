## ADDED Requirements

### Requirement: Resumed sessions preserve persisted permission mode and snapshot reasoning effort
Loading or resuming an existing session without an explicit permission-mode override MUST preserve the session's persisted `permission_mode` rather than overwriting it with the global config default, and snapshot hydration MUST apply the snapshot's `current_effort` to the active model state.

#### Scenario: Resuming an always-approve session under default ask config preserves always-approve
- **WHEN** a session saved with `permission_mode = always-approve` is resumed via `load_session` (or headless `--resume` without `--permission-mode`) while global config defaults to `ask`
- **THEN** the resumed session retains `permission_mode = always-approve` in both runtime gate state and persisted metadata

#### Scenario: Snapshot hydration preserves reasoning effort
- **WHEN** Pager applies a `SessionRuntimeSnapshot` whose `model_state.current_effort` is `Some(High)`
- **THEN** the agent view's `models.reasoning_effort` reflects `Some(High)` rather than resetting to `None`

### Requirement: Session deletion checks active turns before closing and reports exact invalidation
Deleting a session MUST NOT close a locally open session that is currently busy, and deletion failures MUST accurately report whether the local runtime handle was invalidated.

#### Scenario: Deleting a busy open session fails without closing it
- **WHEN** `Effect::DeleteSession` targets a locally open session with an active root turn
- **THEN** the runtime refuses deletion without closing the session and returns `DeleteSessionFailed` with `runtime_invalidated: Some(false)`

#### Scenario: Deleting a non-open or closed session reports exact invalidation on error
- **WHEN** `delete_session` fails on a session that was not open locally
- **THEN** `DeleteSessionFailed` reports `runtime_invalidated: Some(false)`, whereas a failure after closing a locally open idle session reports `runtime_invalidated: Some(true)`
