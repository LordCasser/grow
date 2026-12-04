# Verification: Align Grow v3 CI Workflows, Release Contracts, and Test Suites

Date: 2026-12-04  
Branch: `refactor/v3.0` (base commit `fcaa4191f`)

## 1. Contract, Syntax, Boundary, and OpenSpec Checks

- `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/tests -v`
  - **PASS**: `Ran 43 tests in 19.450s — OK (skipped=1)` (only OHOS aarch64 musl container smoke skipped on macOS host).
  - Covers publish DAG fail-closed invariants, `changelogs/${version}.md` sync across `release.yml` and `validate-release.sh`, Cargo/cross/`run_exact_cargo_test.py` workspace package & `--lib` target verification (including `-- --lib` and `cargo build --lib -p cli`), Windows `paths:` file-glob validity (including bare-directory rejection), `scripts/test_cli_smoke.py` wiring in `build-one.yml` and `local-coordination.yml`, `if: always()` `--scrub-cache` checks, fail-closed POSIX YAML validation, and zero deleted v2 crate/script references.
- `bash -n scripts/build-ohos.sh scripts/validate-release.sh scripts/fetch-cargo-deps.sh`
  - **PASS** (exit 0).
- `ruby -ryaml -e 'Dir.glob(".github/workflows/*.yml").sort.each { |f| YAML.load_file(f); puts "YAML OK: #{f}" }'`
  - **PASS** across all 6 workflow files (`build-one.yml`, `core-regression.yml`, `local-coordination.yml`, `openspec.yml`, `release.yml`, `windows-session-storage.yml`).
- Foundational dependency boundary script (exact Python snippet from `.github/workflows/core-regression.yml`):
  - **PASS** (`['grow-runtime', 'pager-render', 'tool-types', 'tools', 'update']`).
- `openspec validate --all --strict --no-interactive`
  - **PASS**: `19 passed, 0 failed (19 items)`.

## 2. Hermetic Real-Binary Smoke Test (`scripts/test_cli_smoke.py`)

- `cargo build --locked -p cli --bin grow`
  - **PASS** (zero warnings in `grow-runtime`, `pager`, `pager-minimal`, `cli`).
- `PYTHONDONTWRITEBYTECODE=1 python3 -O scripts/test_cli_smoke.py --binary target/debug/grow`
  - **PASS** (all 6 stages green under `-O`):
    1. `PASS CLI --version and version --json` (non-empty `currentVersion` and `channel`)
    2. `PASS grow doctor --json` (`schemaVersion == "1"`)
    3. `PASS headless -p read_file + conversation_spawn/conversation_observe`
    4. `PASS grow sessions list observes persisted session`
    5. `PASS cold --resume across process restart`
    6. `PASS grow export multi-agent tree and no-replace collision rejection` (verifies hydrated `responseRef` assistant replies, separate parent/child trees, and fail-closed collision preserving existing file sentinel)

## 3. Local CI Mirror of All Workflow Gates

### 3.1 `.github/workflows/core-regression.yml`
- **All 27 `--lib` workspace crates** (`cargo test --locked --lib -p ... -- --test-threads=4`): **12,487 passed, 0 failed**:
  - `agent`: 327 passed
  - `client-support`: 130 passed (3 ignored)
  - `config`: 88 passed
  - `config-types`: 39 passed
  - `crash-handler`: 31 passed
  - `diagnostics`: 56 passed (+1 child-exec subprocess test)
  - `fast-worktree`: 323 passed
  - `grow-gix-status`: 9 passed
  - `grow-runtime`: 106 passed
  - `hooks`: 231 passed
  - `hunk-tracker`: 210 passed (1 ignored)
  - `markdown`: 505 passed (1 ignored)
  - `mcp`: 9 passed
  - `pager`: 6,623 passed (7 ignored); re-verified after review fixes: `transcript_projection` 13/13 (including `capture_in_fails_closed_on_corrupted_or_unsupported_solaris_v1_journals`), `export_cmd` 7/7
  - `pager-minimal`: 106 passed — re-verified **3 consecutive runs** (`-- --test-threads=4`) after fixing `.lock()` on all `Theme::current()` tests in `commit_tests.rs` and `panel.rs`
  - `pager-render`: 1,031 passed (1 ignored)
  - `paths`: 21 passed
  - `sandbox`: 57 passed
  - `sqlite-journal`: 19 passed
  - `test-support`: 61 passed
  - `tool-protocol`: 25 passed
  - `tool-runtime`: 38 passed
  - `tool-types`: 162 passed
  - `tools`: 2,099 passed (7 ignored; +2 subprocess tests)
  - `tty-utils`: 29 passed (+1 subprocess test)
  - `update`: 133 passed
  - `version`: 1 passed
- **CLI binary unit tests** (`cargo test --locked -p cli --bin grow -- --test-threads=4`): **2 passed, 0 failed**.
- **Runtime E2E** (`cargo test --locked -p grow-runtime --test e2e_runtime -- --test-threads=4`): **20 passed, 0 failed** (including `inspect_session_transcript_hydrates_response_ref_text_reasoning_and_tools`).
- **Crash-handler ownership** (`cargo test --locked -p crash-handler --test ownership -- --test-threads=1`): **3 passed, 0 failed** (1 ignored).
- **Settings E2E** (`cargo test --locked -p pager --test settings_e2e -- --test-threads=4`): **236 passed, 0 failed**.
- **Selected Pager PTY regressions** (all 20 exact `scripts/run_exact_cargo_test.py` invocations against `PAGER_BINARY=$PWD/target/debug/grow`): **20/20 passed**:
  - `pty_e2e_smoke` (4/4): `welcome_screen`, `agent_response`, `plan_revise_empty_enter_does_not_approve`, `wrap_clean_exit_stays_byte_transparent`
  - `pty_e2e_minimal` (6/6): `minimal_thinking_is_visually_distinct_from_output`, `minimal_transcript_opens_in_pager`, `minimal_new_session_keeps_history_and_resets`, `minimal_resize_preserves_committed_scrollback`, `minimal_esc_cancels_running_turn`, `minimal_transcript_pager_restore_no_artifacts`
  - `pty_e2e_config_ui` (2/2): `show_thinking_blocks_toggle_hides_existing_pty`, `verb_group_fold_expand_collapse_pty`
  - `pty_e2e_shell_tools` (1/1): `edit_merge_parallel_pty`
  - `pty_e2e_scroll_selection` (1/1): `read_tool_header_selection_copies_path_only_pty`
  - `pty_e2e_queue` (3/3): `send_now_tip_after_mid_turn_queue`, `esc_cancels_running_turn_from_prompt_preserves_draft`, `esc_cancels_running_turn_from_scrollback`
  - `pty_e2e_persistence` (3/3): `continue_resumes_session_with_history`, `background_task_reaped_on_quit`, `local_draft_recovers_after_quit`

### 3.2 `.github/workflows/local-coordination.yml`
- `cargo test --locked -p pager --lib coordination`: **23 passed, 0 failed**.
- `cargo test --locked -p pager-minimal --lib coordination`: **4 passed, 0 failed**.
- All **12/12** exact `scripts/run_exact_cargo_test.py` selections (6 `grow-runtime --lib`, 2 `grow-runtime --test e2e_runtime`, 4 `pager --lib export_cmd`): **PASS**.
- Real-binary smoke `scripts/test_cli_smoke.py`: **PASS**.

### 3.3 `.github/workflows/windows-session-storage.yml`
- All **14/14** exact `scripts/run_exact_cargo_test.py` selections (`grow-runtime::storage` x4, `grow-runtime --test e2e_runtime` x1, `pager::local_drafts` x3, `pager::export_cmd` x2, `config::fs_atomic` x4): **PASS** on macOS host.
- `#[cfg(windows)] rename_no_replace` (`MoveFileExW(..., 0)` + `ERROR_ALREADY_EXISTS`/`ERROR_FILE_EXISTS` → `AlreadyExists`) verified against local `windows-sys-0.59.0` definitions and `Cargo.lock` (zero lock churn); Windows runtime execution will be verified by the `windows-2025` runner in CI.

## 4. Independent Reviews

- **Adversarial Plan Review** (`software-architect`, `ef23fe90-e7b4-40ab-a78d-35711a3c9b2c`): 5 Blocking + 6 Important + 3 Minor findings incorporated prior to implementation.
- **Adversarial Code Review** (`software-architect`, `99050f54-3a13-42b4-bf68-006b6d2e0053`):
  - Round 1: 1 Blocking (B1: fail-closed production `TranscriptSnapshot::capture_in` without legacy fallback on corrupt/unsupported Solaris v1 volumes), 3 Important (I1–I3), 7 Minor — all fixed and verified.
  - Round 2: Verified B1, I1–I3, and Minor items resolved; flagged 1-line `.lock()` fix in `pager-minimal/src/panel.rs:704` (I4) with explicit conditional LGTM once fixed and verified with `cargo test --locked -p pager-minimal --lib`. Fixed and verified 3x (106/106).
