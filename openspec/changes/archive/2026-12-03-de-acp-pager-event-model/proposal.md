# Proposal: de-acp-pager-event-model

## Why
Grow V3 runs entirely in-process on `grow-runtime` + `solaris-agent` with zero external ACP JSON-RPC transport, yet `pager` still carries legacy V2 ACP naming across its internal event model and streaming modules (`src/acp/`, `src/protocol.rs`, `src/slash/acp_command.rs`, `src/headless/reducer/acp.rs`, `AcpUpdateTracker`, `AcpSlashCommand`, `AcpReducer`, `ProjectedUpdate::Acp`, and `*_acp_*` helper/field names). Removing this stale V2 protocol branding makes the pager codebase cleanly reflect its actual V3 in-process architecture without altering any TUI or headless behavior.

## What Changes
- Rename `crates/codegen/pager/src/acp/` (`meta.rs`, `model_state.rs`, `tracker.rs`, `mod.rs`) to `crates/codegen/pager/src/stream/` (`pub mod stream;`), and update the 3 external `TurnActivity` imports in `crates/codegen/pager-minimal/src/live.rs`.
- Rename `crates/codegen/pager/src/protocol.rs` to `crates/codegen/pager/src/event_model.rs` (`pub mod event_model;`) and replace `use crate::protocol as acp;` / `acp::` imports with domain-neutral `event_model::`.
- Rename `crates/codegen/pager/src/slash/acp_command.rs` (`AcpSlashCommand`) to `crates/codegen/pager/src/slash/host_command.rs` (`HostSlashCommand`).
- Rename `crates/codegen/pager/src/headless/reducer/acp.rs` (`AcpReducer`, `AcpLine`, `AcpUsageLine`, `AcpEndLine`) and its test file `acp_reducer.rs` to `streaming_json.rs` (`StreamingJsonReducer`, `StreamingJsonLine`, `StreamingJsonUsageLine`, `StreamingJsonEndLine`) and `streaming_json_reducer.rs`.
- Rename `AcpUpdateTracker` → `StreamUpdateTracker`, `ProjectedUpdate::Acp` → `ProjectedUpdate::SessionUpdate`, and internal `*_acp_*` command/tool/state identifiers (`bootstrap_host_commands`, `sync_host_commands`, `set_host_commands`, `apply_host_commands`, `pending_host_commands`, `take_pending_host_commands`, `pending_runtime_tools`, `take_pending_runtime_tools`, `host_commands_synced_generation`, `set_runtime_state`).
