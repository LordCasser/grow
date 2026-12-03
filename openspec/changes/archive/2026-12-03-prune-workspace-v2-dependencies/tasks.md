# Tasks: prune-workspace-v2-dependencies

- [x] 1. Remove `crates/codegen/fsnotify` and `crates/codegen/tracing-macros` from root `Cargo.toml` and delete both directories.
- [x] 2. Remove the 28 unreferenced `[workspace.dependencies]` entries from root `Cargo.toml`.
- [x] 3. Run workspace check (`cargo check --workspace --all-targets`) and core crate tests (`grow-runtime`, `tools`, `agent`, `pager`, `pager-minimal`), write `verification.md`, validate, and archive change.
