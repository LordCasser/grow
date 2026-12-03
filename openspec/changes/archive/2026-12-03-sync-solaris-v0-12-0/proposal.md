# Proposal: Sync Solaris Agent SDK to v0.12.0 and Adopt Native Observability Primitives

## Why
Upstream `solaris-agent` v0.12.0 (`e1bc8e86`) shipped all 2 runtime bugfixes and 4 WatchHub/query observability primitives requested by Grow:
1. Binding-only `followUp` directives no longer trigger ghost empty turns; `Session::resume` / `ConversationHandle::resume` are now `Send` and deadlock-free.
2. `WatchEvent(type: "usage")` pushes step-level attempt usage directly (strictly before `turn_completed`/`turn_failed`/`turn_cancelled`), removing Grow's temporary tool-completion usage polling workaround.
3. `WatchEvent(type: "tool")` now carries `callId`, inline `rawArguments` (`<= 4 KiB`), `argumentsBytes`, `argumentsOversized`, `errorCode`, `effectUncertain`, and Async ReAct `schedule: { batchRef, ack, delivered }`, while `tool_facts_by_refs` supports on-demand `include_arguments: true` and `tool_progress` includes `summary`.
4. `Session::artifact_source` and `SessionInspector::artifact_source` provide pure in-memory, zero-disk-I/O artifact provenance across both live turns and cold-reopened historical sessions, replacing Grow's process-local `LiveToolGateState.artifact_sources` table.

## What Changes
- Sync `Cargo.lock` to local path dependency `solaris-agent` `0.12.0`.
- Replace `grow-runtime` temporary workarounds with native `v0.12.0` primitives:
  - Subscribe directly to `WatchEvent(type: "usage")` for live step-level usage/Goal/context updates (and persist Goal totals on `turn_failed` / `turn_cancelled` as well as `turn_completed` / `compaction_settled`), deleting the tool-completion piggyback.
  - Consume `callId`, inline `rawArguments`, `errorCode`, `effectUncertain`, `schedule` (`batchRef`, `ack`, `delivered`), and `interactionId` from `WatchEvent(type: "tool")`; hydrate oversized (`> 4 KiB`, non-oversized-error) queued/running arguments on demand via `tool_facts_by_refs(..., include_arguments: true)`; avoid calling `tool_value` for non-terminal queued/running calls; stop double-emitting `ToolProgress` when Solaris's `progress_fn` sink is attached.
  - Add `ToolCallLifecycle::Backgrounded` and `ToolCallSchedule` on `RuntimeEvent::ToolCallState`, deriving `Queued` / `AwaitingApproval` / `Running` / `Backgrounded` / `Completed` / `Failed` / `Cancelled` directly from Solaris's 5-state contract + `interactionId` + `dispatchStarted` + `schedule.ack`.
  - Delete `LiveToolGateState.artifact_sources` and `find_artifact_ref_in_str`; resolve `read_artifact` provenance via zero-disk-I/O `artifact_source(...)` in both live Watch projection and historical `read_messages_page` hydration.
- Project `v0.12.0` Async ReAct lifecycle and schedule cues in `pager` (`runtime_handler.rs`, `tracker.rs`, `headless.rs`): correlate live tool events on `call_ref` (keeping true model `call_id` for headless/transcript), propagate updated `grow/tool` metadata across `ToolCallUpdate`, prefer actively running tools over queued/backgrounded tools in spinner activity, and display truthful `Queued` / `Awaiting approval` / `Backgrounded` / `Cancelled` cues.

## Impact
- **Modified crates**: `grow-runtime`, `pager`, workspace `Cargo.lock`.
- **Delta specs**: `openspec/specs/behavior-goal/spec.md`, `openspec/specs/client-surfaces/spec.md`.
