# Verification: `unify-grow-paths-and-layout` (Stage 2A)

## Unit & Integration Test Suites

All affected crates compiled and passed cleanly after final edits:

- `cargo test --offline -p config --lib`: **86 passed, 0 failed**
- `cargo test --offline -p agent --lib`: **339 passed, 0 failed**
- `cargo test --offline -p tools --lib`: **2492 passed, 0 failed**
- `cargo test --offline -p client-support --lib`: **130 passed, 0 failed**
- `cargo test --offline -p diagnostics --lib`: **55 passed, 0 failed**
- `cargo test --offline -p sandbox --lib`: **55 passed, 0 failed**
- `cargo test --offline -p grow-runtime --lib`: **47 passed, 0 failed**
- `cargo test --offline -p fast-worktree --lib`: **176 passed, 0 failed**
- `cargo test --offline -p update --lib`: **133 passed, 0 failed**
- `cargo test --offline -p update --test test_io`: **25 passed, 0 failed**
- `cargo test --offline -p pager-render --lib`: **1029 passed, 0 failed** (1 ignored)
- `cargo test --offline -p pager --lib -- docs::tests du_cmd local_drafts slash::mru session_title_resolve text_first_send_checkpoint_io_failure_still_blocks_runtime`: **all passed, 0 failed**
- `cargo test --offline -p pager --test grow_home_paths --test settings_e2e`: **all passed, 0 failed**
- `cargo test --offline -p cli --bin grow`: **all passed, 0 failed**
- `cargo build --offline --bin grow`: **succeeded**

## Real-Binary & Live End-to-End Verification

1. **Read-only early dispatch (`doctor_early_dispatch`)**:
   - `PAGER_BINARY="$PWD/target/debug/grow" cargo test --offline -p pager --test doctor_early_dispatch -- --ignored doctor_json_bypasses_unrelated_startup_state du_json_bypasses_unrelated_startup_state`: **2 passed, 0 failed**.
   - Confirmed `grow du --json` and `grow doctor --json` against an empty temp `$GROW_HOME` create **zero** files or directories.
2. **Live `grow --sandbox off --trust -p "say hello"` session against local mock HTTP server**:
   - Exited `0` and returned `"hello from grow"`.
   - Observed exact `$GROW_HOME` top-level entries: `['bin', 'cache', 'config.toml', 'logs', 'state']`.
   - Verified zero `solaris` branding, zero `active_sessions.json`, zero `trusted_folders.toml`, and zero on-disk `workflows/deep-research.rhai` dump.
   - Verified pure engine session dir `state/sessions/<sid>`: `['.lock', 'index', 'journal.jsonl']` (zero Grow host files).
   - Verified separated host/tool session dir `state/session-files/<sid>`: `['file-baselines', 'meta.json']`.
3. **Interactive PTY startup probe**:
   - Confirmed `grow` TUI startup populates only tiered directories (`bin/`, `cache/docs/user-guide/`, `logs/crash/`, `state/{drafts,session-files,sessions,worktrees/{pool,sessions}}`).
