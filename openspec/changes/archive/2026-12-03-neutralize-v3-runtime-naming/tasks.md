# Tasks: neutralize-v3-runtime-naming

- [x] 1. Neutralize internal symbols in `crates/grow-runtime/src/{config,storage,live_config,presets,types,trajectory,tools,workflow_host,controller}.rs`.
- [x] 2. Neutralize internal symbols and call sites in `crates/codegen/pager/src/{app/runtime_handler,app/session_startup,app/root/effects/mod,transcript_projection}.rs`.
- [x] 3. Remove the resolved naming-debt item from `openspec/backlog.md`.
- [x] 4. Run `cargo test -p grow-runtime --lib --quiet`, `cargo test -p pager --lib --quiet`, `cargo build --release -p cli --bin grow`, and `openspec validate --all --strict --no-interactive`; write `verification.md` and archive change.
