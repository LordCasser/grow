# Design: Adopt Solaris Agent v0.12.0 Native Primitives

## 1. Zero-Workaround Replacement Matrix

| Previous Host Workaround (v0.11.1) | Native Solaris v0.12.0 Replacement |
| --- | --- |
| Piggyback `publish_live_usage_and_goal` on every terminal `"tool"` event | First-class `"usage"` arm in `project_solaris_watch_event` (`turn \| sideband \| probe \| compaction \| recall`), plus durable Goal persist on `turn_completed`, `turn_failed`, `turn_cancelled`, and `compaction_settled` |
| Process-local `LiveToolGateState.artifact_sources` map + `find_artifact_ref_in_str` regex scanning on every completed tool | Zero-disk-I/O `Session::artifact_source` / `SessionInspector::artifact_source` on `read_artifact` (live + cold-reopened history), with optional `tool_facts_by_refs(include_arguments: true)` hint for the producing call |
| Call `session.tool_value(&call_ref)` on every `"tool"` event (even while queued/running) and fake `call_id = call_ref` | Read `callId`, inline `rawArguments` (`<= 4 KiB`), `errorCode`, `effectUncertain`, `interactionId`, and `schedule` straight from `"tool"` watch events; call `tool_facts_by_refs(..., include_arguments: true)` only when `rawArguments` is omitted and `argumentsBytes > 0 && !argumentsOversized`; read `tool_value` only when terminal/backgrounded |
| Coarse `status` mapping losing `backgrounded`, `interactionId`, and `schedule.ack == "queued"` | Exact mapping of Solaris 5-state contract (`running`, `succeeded`, `failed`, `not-executed`, `backgrounded`) + `interactionId` + `dispatchStarted` + `schedule: { batchRef, ack, delivered }` into `ToolCallLifecycle` (adding `Backgrounded`) and `ToolCallSchedule` |
| Duplicate `ToolProgress` emit from `tools.rs::BashOutputChunk` with mismatched `ctx.call_id` alongside Solaris `tool_progress` (`callRef`) | Emit direct fallback `ToolProgress` only when Solaris `progress_fn` sink is absent; read `progress` with `summary` fallback on `"tool_progress"` |

## 2. Identity & Metadata Flow (`grow-runtime` → `pager`)
- `RuntimeEvent::ToolCallState.call_id` carries Solaris `callId` (falling back to `callRef`), matching `TranscriptToolCall.call_id` and headless JSON output.
- `RuntimeEvent::ToolCallState.call_ref` carries Solaris `callRef`, matching `ToolProgress` and `ToolApproval`.
- `pager/src/app/runtime_handler.rs` keys live `AcpUpdateTracker` tool tracking by `if !call_ref.is_empty() { call_ref } else { call_id }` so live updates, progress streaming, and approval prompts always converge onto the same scrollback row.
- `runtime_handler.rs` embeds `lifecycle`, optional `scheduleAck`, optional `scheduleDelivered`, and optional `effectUncertain` inside `grow/tool` meta on BOTH initial `ToolCall` and every `ToolCallUpdate`; `tracker.rs` updates `pending.base.meta` on `ToolCallUpdate` and `merge_tool_call_update`.

## 3. TUI Presentation of Async ReAct Lifecycle
- `AcpUpdateTracker::activity()` prioritizes actively executing tools (`Running`) ahead of `AwaitingApproval`, `Queued`, and `Backgrounded` tools; when only queued, waiting-approval, or backgrounded tools are in flight, the spinner reflects that exact state (`Queued: …`, `Waiting approval: …`, `Backgrounded: …`).
- `tool_call_to_block` renders `Queued`, `Awaiting approval`, `Backgrounded`, and `Cancelled` (`not-executed`) truthfully instead of collapsing `not-executed` into generic `"Failed"` / `"Command failed"`.
- Historical `read_messages_page` enriches `read_artifact` tool calls with `artifactSource` via `IndexedHistoryReader::artifact_source` (implemented for both `Session` and `SessionInspector`), so resumed sessions render human-readable artifact provenance identical to live turns.
