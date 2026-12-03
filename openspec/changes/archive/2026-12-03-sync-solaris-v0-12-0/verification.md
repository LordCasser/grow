# Verification — `sync-solaris-v0-12-0`

## Dependency Sync
- `cargo update -p solaris-agent`: updated `Cargo.lock` from `solaris-agent v0.11.1` → `v0.12.0` (local path `../solaris-agent/rust`, tag `v0.12.0`, commit `e1bc8e86`).

## Automated Test & Build Results

| Suite | Command | Result |
| --- | --- | --- |
| `grow-runtime` | `cargo test -p grow-runtime --lib --quiet` | **91 passed, 0 failed** (incl. `solaris_v0_12_tool_lifecycle_schedule_and_error_classification`, `solaris_v0_12_binding_only_followup_has_no_ghost_turn_and_resume_is_send`, `orchestrator_goal_set_preserves_orchestrator_behavior_and_tools`) |
| `pager` | `cargo test -p pager --lib --quiet` | **6,654 passed, 0 failed**, 7 ignored (incl. `async_react_lifecycle_meta_updates_activity_priority_and_cancelled_display`, `tool_call_state_correlates_on_call_ref_and_projects_async_react_backgrounded_and_cancelled`) |
| Release binary | `cargo build --release -p cli --bin grow` | Succeeded (`./target/release/grow`) |
| PTY E2E (smoke) | `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke -- --ignored --test-threads=4` | **29 passed, 0 failed** (36.33s) |
| PTY E2E (`Edit` fold) | `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_config_ui -- --ignored verb_group_fold_expand_collapse_pty` | **1 passed, 0 failed** (5.99s) |

## Contract Coverage Check

1. **Bug #1 & Bug #2 (`behavior-goal`)**: Verified via `solaris_v0_12_binding_only_followup_has_no_ghost_turn_and_resume_is_send` — compile-time `Send` check on `Session::resume` passes, and consecutive idle `switch_behavior_for` calls (binding-only `followUp`) produce zero ghost `TurnStarted` events.
2. **Native `WatchEvent(type: "usage")` (`behavior-goal`)**: `project_solaris_watch_event` subscribes directly to `"usage"` (driving live `UsageUpdated`, `GoalUpdated`, and `ContextUpdated`) and persists Goal totals on `turn_completed`, `turn_failed`, `turn_cancelled`, and `compaction_settled`; the temporary tool-completion usage polling piggyback has been deleted.
3. **Inline `rawArguments`, `callId`, `tool_facts_by_refs`, and Async ReAct `schedule` (`client-surfaces`)**: `project_solaris_watch_event` parses `callId`, inline `rawArguments`, `errorCode`, `effectUncertain`, `interactionId`, and `schedule` (`batchRef`, `ack`, `delivered`), queries `tool_facts_by_refs(..., include_arguments: true)` only for non-oversized large arguments (`> 4 KiB`), avoids `tool_value` on queued/running calls, and avoids duplicate `BashOutputChunk` `ToolProgress` emissions when Solaris `progress_fn` sink is attached. `pager` correlates live tool events on `call_ref`, propagates `grow/tool` lifecycle metadata on `ToolCallUpdate`, prioritizes actively running tools over queued/backgrounded tools in spinner activity, and renders `Cancelled` cleanly while preserving prior streamed output.
4. **Zero-disk-I/O `artifact_source(...)` (`client-surfaces`)**: Deleted `LiveToolGateState.artifact_sources` and `find_artifact_ref_in_str`; both live `read_artifact` watch events and cold-reopened `read_messages_page` history resolve `artifactSource` via `Session::artifact_source` / `SessionInspector::artifact_source`.
