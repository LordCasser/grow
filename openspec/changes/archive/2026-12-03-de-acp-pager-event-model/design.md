# Design: de-acp-pager-event-model

## Scope & Safety
This is a strictly behavior-preserving internal rename across `crates/codegen/pager` and 3 import lines in `crates/codegen/pager-minimal/src/live.rs`:
- All serde tags, JSON field names (`streaming-json` wire format), `diagnostics::debug_log::ACP_UPDATE_TARGET` log target strings, and `apply_turn_start_shim` runtime logic remain unchanged.
- All 6,685 `pager` unit tests, 105 `pager-minimal` tests, and `cli` build remain green with zero compiler warnings.

## Module & Symbol Mapping
| Legacy V2 ACP Name | V3 Domain-Neutral Name |
| --- | --- |
| `pager::acp` (`src/acp/`) | `pager::stream` (`src/stream/`) |
| `pager::protocol` (`src/protocol.rs`) | `pager::event_model` (`src/event_model.rs`) |
| `AcpUpdateTracker` | `StreamUpdateTracker` |
| `src/slash/acp_command.rs` / `AcpSlashCommand` | `src/slash/host_command.rs` / `HostSlashCommand` |
| `src/headless/reducer/acp.rs` / `AcpReducer` | `src/headless/reducer/streaming_json.rs` / `StreamingJsonReducer` |
| `ProjectedUpdate::Acp` | `ProjectedUpdate::SessionUpdate` |
| `*_acp_commands` / `*_acp_tools` / `set_acp_state` | `*_host_commands` / `*_runtime_tools` / `set_runtime_state` |
