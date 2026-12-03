# Verification: de-acp-pager-event-model

## Implemented Changes
- Renamed `crates/codegen/pager/src/acp/` → `crates/codegen/pager/src/stream/` (`pub mod stream;`) and updated the 3 external `TurnActivity` references in `crates/codegen/pager-minimal/src/live.rs`.
- Renamed `crates/codegen/pager/src/protocol.rs` → `crates/codegen/pager/src/event_model.rs` (`pub mod event_model;`) and replaced all `use crate::protocol as acp;` / `acp::` imports across 132 files with `use crate::event_model;` / `event_model::`.
- Renamed `crates/codegen/pager/src/slash/acp_command.rs` (`AcpSlashCommand`) → `crates/codegen/pager/src/slash/host_command.rs` (`HostSlashCommand`), `RegistrySource::Acp` → `RegistrySource::Host`.
- Renamed `crates/codegen/pager/src/headless/reducer/acp.rs` (`AcpReducer`, `AcpLine`, `AcpUsageLine`, `AcpEndLine`) + `messages/tests/acp_reducer.rs` → `streaming_json.rs` (`StreamingJsonReducer`, `StreamingJsonLine`, `StreamingJsonUsageLine`, `StreamingJsonEndLine`) + `streaming_json_reducer.rs`.
- Renamed `AcpUpdateTracker` → `StreamUpdateTracker`, `ProjectedUpdate::Acp` → `ProjectedUpdate::SessionUpdate`, and internal `*_acp_*` command/tool/state helpers (`bootstrap_host_commands`, `sync_host_commands`, `set_host_commands`, `apply_host_commands`, `pending_host_commands`, `take_pending_host_commands`, `pending_runtime_tools`, `take_pending_runtime_tools`, `host_commands_synced_generation`, `set_runtime_state`).

## Verification Commands & Results
1. `cargo test -p pager --lib --quiet`: **6685 passed**, 0 failed, 7 ignored (0 Rust warnings).
2. `cargo test -p pager-minimal --lib -- --test-threads=1 --quiet`: **105 passed**, 0 failed.
3. `cargo test -p pager-render --lib --quiet`: **1031 passed**, 0 failed, 1 ignored.
4. `cargo test -p grow-runtime --quiet`: **100 passed** (unit) + **20 passed** (`e2e_runtime`).
5. `cargo check -p cli --bin grow`: **passed** (0 errors, 0 warnings).
6. `openspec validate --all --strict --no-interactive`: **19/19 passed**.
