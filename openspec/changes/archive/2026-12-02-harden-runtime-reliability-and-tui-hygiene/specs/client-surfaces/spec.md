## ADDED Requirements

### Requirement: Pager exit drains cleanup and lag recovery reconciles snapshot and history
Exiting Pager from runtime-drained effects MUST run post-loop draft checkpointing and notification shutdown, lag recovery MUST reconcile both runtime snapshots and latest transcript history, and Hashline/`write` tools MUST map to their semantic `ToolKind` and edit approval layout.

#### Scenario: Runtime slow-observer reconnect emits a fresh snapshot
- **WHEN** the Solaris `WatchStream` disconnects with `slow-observer` and reconnects
- **THEN** the runtime emits a fresh `RuntimeEvent::Snapshot` for the session so observers reconcile missed lifecycle updates

#### Scenario: Hashline and write tools classify accurately for rendering and approval
- **WHEN** Pager inspects tool names `write`, `GrowHashline:hashline_read`, `GrowHashline:hashline_edit`, and `GrowHashline:hashline_grep`
- **THEN** they map to `Edit`, `Read`, `Edit`, and `Search` respectively, and `write`/`hashline_edit` render edit approval affordances
