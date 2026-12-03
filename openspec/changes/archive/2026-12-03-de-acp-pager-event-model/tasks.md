# Tasks: de-acp-pager-event-model

- [x] 1. Rename `src/acp/` → `src/stream/`, `src/protocol.rs` → `src/event_model.rs`, `src/slash/acp_command.rs` → `src/slash/host_command.rs`, and `src/headless/reducer/acp.rs` → `src/headless/reducer/streaming_json.rs` (+ test file).
- [x] 2. Update all internal references in `crates/codegen/pager/src/` and `crates/codegen/pager-minimal/src/live.rs` to use `stream`, `event_model`, `StreamUpdateTracker`, `HostSlashCommand`, `StreamingJsonReducer`, `ProjectedUpdate::SessionUpdate`, and domain-neutral `*_host_commands` / `*_runtime_tools` / `set_runtime_state` identifiers.
- [x] 3. Verify zero warnings and full test pass across `pager`, `pager-minimal`, `pager-render`, `grow-runtime`, and `cli`, write `verification.md`, validate, and archive change.
