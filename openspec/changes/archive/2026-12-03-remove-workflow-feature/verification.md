# Verification: Remove Rhai Workflow Subsystem (`2026-12-03-remove-workflow-feature`)

## 1. Static & Dependency Checks

- `cargo check --workspace --all-targets`: passed (`0` errors; `0` warnings across all modified crates).
- `Cargo.lock` dependency check (`! rg -q 'name = "rhai"' Cargo.lock`): passed (`rhai` and all Rhai transitive dependencies removed).
- Source/manifest residue audit (`rg -n -i "workflow|rhai" Cargo.toml crates/ --glob "*.rs" --glob "*.toml" --glob "*.json"`): confirmed zero remaining Workflow subsystem code, tools, events, UI overlays, or `rhai` references; only negative regression assertions verifying `/workflow`, `/workflows`, `/workflow-run`, and `/behavior workflow` stay rejected, plus unrelated English prose/path strings.

## 2. Automated Test Suites

| Command | Result |
| --- | --- |
| `cargo test -p tool-types --lib` | `162 passed; 0 failed` |
| `cargo test -p config-types --lib` | `39 passed; 0 failed` |
| `cargo test -p config --lib paths::tests` | `3 passed; 0 failed` |
| `cargo test -p tools --lib` | `2081 passed; 0 failed; 7 ignored` |
| `cargo test -p agent --lib` | `322 passed; 0 failed` |
| `cargo test -p grow-runtime --lib` | `100 passed; 0 failed` |
| `cargo test -p grow-runtime --test e2e_runtime -- --test-threads=1` | `19 passed; 0 failed` |
| `cargo test -p pager-minimal --lib -- --test-threads=1` | `105 passed; 0 failed` |
| `cargo test -p pager --lib -- --test-threads=1` | `6606 passed; 0 failed; 7 ignored` |
| `cargo test -p cli --bins` | `2 passed; 0 failed` |

**Total verified**: `9,439 passed; 0 failed`.

### Notes on Unrelated Pre-existing Test Limits
- `cargo test -p config --lib` reports 1 failure in `managed_text::validator::tests::completed_validator_reports_teardown_failure` due to host sandbox `killpg` (`Operation not permitted (os error 1)`), unrelated to removing `GrowPaths::workflows_dir()`.
- `cargo test -p pager --test settings_e2e` reports 6 pre-existing failures solely for the unrelated `edit_expanded_by_default` setting (`rg -i workflow crates/codegen/pager/tests/settings_e2e.rs` returns zero matches).

## 3. OpenSpec Validation

- Pre-archive: `openspec validate --all --strict --no-interactive` -> `19 passed, 0 failed`.
- Post-archive (after merging deltas, removing empty `openspec/specs/workflow-execution/`, and updating `openspec/README.md`): verified via `openspec validate --all --strict --no-interactive`.

## 4. Release Build

- `cargo build --release -p cli` -> verified clean build of `target/release/grow`.
