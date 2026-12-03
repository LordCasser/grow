# Tasks: sync-solaris-v0-15-0

- [x] 1. Update `crates/grow-runtime/src/controller.rs` (`ContextOptions` construction via `..ContextOptions::default()` and version comment) and sync workspace `Cargo.lock` to `solaris-agent` `0.15.0`.
- [x] 2. Update developer and architecture documentation (`docs/architecture/README.md`, `docs/development.md`, `crates/grow-runtime/README.md`) to `solaris-agent` `v0.15.0`.
- [x] 3. Add end-to-end regression tests in `crates/grow-runtime/src/controller.rs` covering >4 KiB tool-call argument integrity under Anthropic Messages multi-turn replay and >8 KiB inline tool output under 200K `contextTokens`.
- [x] 4. Run `cargo test -p grow-runtime --lib --quiet`, `cargo test -p pager --lib --quiet`, `cargo build --release -p cli --bin grow`, and `openspec validate --all --strict --no-interactive`; write `verification.md` and archive change.
