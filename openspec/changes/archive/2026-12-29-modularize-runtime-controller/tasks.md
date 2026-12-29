# Tasks: Modularize `grow-runtime` `RuntimeController`

- [x] 1. Create minimal OpenSpec change under `openspec/changes/modularize-runtime-controller/` with `skip_specs: true` documenting zero contract changes.
- [x] 2. Split `crates/grow-runtime/src/controller.rs` into cohesive submodules under `crates/grow-runtime/src/controller/` (`mod.rs`, `surface.rs`, `session_lifecycle.rs`, `session_query.rs`, `prompts.rs`, `controls.rs`, `runtime_policies.rs`, `watch_projector.rs`, `history.rs`, `tests.rs`) preserving 100% of behavior and public/`pub(crate)` API paths.
- [x] 3. Verify with `cargo test -p grow-runtime`, `cargo clippy -p grow-runtime --all-targets -- -A clippy::never_loop -D clippy::await_holding_lock -D clippy::large_enum_variant`, `cargo check -p pager --lib -p cli --bin grow`, and `openspec validate --all --strict --no-interactive`.
- [x] 4. Record verification results and commit as Commit #2 stacked on `31ee8c9059d1e38e4d6cf8e924d555f424e0f76d`.
- [x] 5. Verify full integrated workspace (`cargo clippy --workspace --all-targets`, `grow-runtime`, `pager`, `pager-minimal`, `cli`, and `openspec validate --all --strict --no-interactive`).
