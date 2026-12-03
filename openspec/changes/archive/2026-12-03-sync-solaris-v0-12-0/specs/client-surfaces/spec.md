## MODIFIED Requirements

### Requirement: ReadArtifact preserves Solaris byte-range payload, provenance, and Read-family folding
Runtime SHALL preserve Solaris `read_artifact` structured output (`artifactRef`, `text`, `nextOffset`, `totalBytes`, `done`) and resolve artifact source attribution via Solaris's zero-disk-I/O `artifact_source(...)` index across both live `WatchStream` turns and cold-reopened `read_messages_page` history without maintaining a separate process-local `artifact_sources` map. Pager SHALL render `read_artifact` with source and byte-range progress, expandable text content, and Read-family verb-group folding instead of bare cyan system rows.

#### Scenario: Consecutive read_artifact calls fold cleanly and show byte range when expanded
- **WHEN** a session executes `read_file`, multiple `read_artifact` slices, and commands in sequence
- **THEN** the `read_artifact` entries fold into the surrounding activity group (`Read N artifacts`) without breaking it, and display their zero-disk-I/O `artifact_source` provenance/ref, byte range (`start–end / total`), completion state, and readable slice text when opened.

#### Scenario: Cold-reopened read_artifact calls retain zero-disk-I/O provenance
- **WHEN** a session is reopened from disk and pages historical messages containing `read_artifact` tool calls
- **THEN** `grow-runtime` resolves provenance from Solaris `artifact_source(...)` and injects `artifactSource` so historical `read_artifact` rows show the same source label as live turns.

## ADDED Requirements

### Requirement: Tool watch projection consumes Solaris v0.12.0 inline arguments, callId, and Async ReAct schedule state
`grow-runtime` SHALL project `WatchEvent(type: "tool")` using Solaris v0.12.0's `callId`, inline `rawArguments` (`<= 4 KiB`), `errorCode`, `effectUncertain`, `interactionId`, and `schedule` (`batchRef`, `ack`, `delivered`), hydrating non-oversized large arguments on demand via `tool_facts_by_refs(..., include_arguments: true)` and reading `tool_value` only when a call is terminal or backgrounded. Runtime SHALL map Solaris's 5-state `call.status` contract (`running`, `succeeded`, `failed`, `not-executed`, `backgrounded`) together with `interactionId`, `dispatchStarted`, and `schedule.ack` into `ToolCallLifecycle` (`Queued`, `AwaitingApproval`, `Running`, `Backgrounded`, `Completed`, `Failed`, `Cancelled`), and Pager SHALL reflect queued, awaiting-approval, backgrounded, and cancelled states truthfully across tool rows and turn activity indicators.

#### Scenario: Queued or built-in tool carries inline rawArguments before execution completes
- **WHEN** Solaris emits `WatchEvent(type: "tool")` with `status = "running"`, `dispatchStarted = false`, `schedule = {"batchRef": "req_1", "ack": "queued"}`, `callId = "call_1"`, and inline `rawArguments`
- **THEN** `grow-runtime` projects `ToolCallLifecycle::Queued`, `call_id = "call_1"`, `schedule = Some(...)`, and parsed `raw_input` immediately without invoking `tool_value`, and Pager displays the queued tool's subject and queued state.

#### Scenario: Backgrounded and not-executed calls render truthfully instead of generic failure
- **WHEN** Solaris emits `status = "backgrounded"` followed by `tool_progress` (`summary`/`progress`), or emits `status = "not-executed"` for an unrun call
- **THEN** `grow-runtime` emits `ToolCallLifecycle::Backgrounded` (retaining live progress updates on the same `callRef` row) and `ToolCallLifecycle::Cancelled` respectively, and Pager displays `"Backgrounded"` / `"Cancelled"` rather than generic `"Failed"` or `"Command failed"`.
