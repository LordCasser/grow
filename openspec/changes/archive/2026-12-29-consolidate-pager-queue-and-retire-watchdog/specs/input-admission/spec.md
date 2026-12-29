## REMOVED Requirements

### Requirement: Prompt status watchdog queries are strictly scoped when prompt_id is supplied
**Reason**: Renamed to reflect retirement of Pager's periodic polling watchdog while preserving the exact strict-scoping guarantee of `RuntimeController::query_prompt_status_for` for event-driven cancel, withdrawal-failure, and snapshot reconciliation.
**Migration**: Replaced by `Prompt status reconciliation queries are strictly scoped when prompt_id is supplied`.

## ADDED Requirements

### Requirement: Prompt status reconciliation queries are strictly scoped when prompt_id is supplied

When `query_prompt_status_for` is called with an explicit `prompt_id = Some(pid)` (for example during event-driven cancel reconciliation, withdrawal failure fallback, or live `RuntimeEvent::Snapshot` resync) and neither conversation turns (matched by `turnId` or `requestId`) nor `DraftQueue` (matched by `item.id == pid`) contains `pid`, it SHALL return `PromptStatusSnapshot::Absent` and SHALL NOT fall back to unscoped `is_conversation_active` or `turns.last()` results from prior turns.

#### Scenario: Slow admission hook receives snapshot reconciliation before turn creation
- **WHEN** a newly submitted prompt remains in `TurnSubmitting` while a `UserPromptSubmit` hook is running, a previous turn already completed, and a live `RuntimeEvent::Snapshot` or cancel reconciliation queries `query_prompt_status_for(..., Some(new_prompt_id))`
- **THEN** `query_prompt_status_for(..., Some(new_prompt_id))` returns `PromptStatusSnapshot::Absent` rather than returning the previous turn's `Terminal` status, and snapshot reconciliation leaves `TurnSubmitting` intact
