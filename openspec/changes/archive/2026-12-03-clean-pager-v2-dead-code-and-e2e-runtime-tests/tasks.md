# Tasks: clean-pager-v2-dead-code-and-e2e-runtime-tests

- [x] 1. Replace deprecated `Atomic::fetch_update` with `try_update` in `pager-render` and `pager`, remove unused imports, and delete unreachable external-ACP match arms.
- [x] 2. Remove dead V2 functions/fields/modules and gate test-only helpers with `#[cfg(test)]` across `crates/codegen/pager/src/` until `pager` and `pager-render` build with 0 warnings (lib + tests).
- [x] 3. Update stale V2 comments (`memory_release.rs`, `screen_mode_relaunch.rs`) and align & rename `crates/grow-runtime/tests/e2e_runtime.rs` to `OverrideScopeKind::Session`.
- [x] 4. Run `cargo test -p grow-runtime`, `cargo test -p pager-render --lib`, `cargo test -p pager --lib`, `cargo test -p pager-minimal --lib`, and `openspec validate --all --strict --no-interactive`; write `verification.md` and archive change.
