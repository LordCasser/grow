# development-workflow Delta Specification

## REMOVED Requirements

### Requirement: Release core gates execute runtime ownership and diagnostics regressions
**Reason**: Grow v3 removed the shared leader daemon (`leader::ownership_tests::leader_cluster_reaps_dedicated_daemon_on_drop_and_unwind`) and deleted v2 crates (`shell`, `chat-state`, `sampling-types`, `sampler`, `memory`, `workflow`, `grow-http`, `third_party/sqlite-vec`). Replaced by `Release core gates execute v3 runtime ownership and diagnostics regressions`.
**Migration**: Enforce v3 foundational dependency boundaries, active v3 workspace library suites plus `cli --bin grow`, `grow-runtime --test e2e_runtime`, `crash-handler --test ownership`, `pager --test settings_e2e`, and verified v3 single-process Pager PTY regressions including `background_task_reaped_on_quit`.

## ADDED Requirements

### Requirement: Release core gates execute v3 runtime ownership and diagnostics regressions
The immutable-commit Core release gate SHALL verify v3 foundational workspace dependency boundaries, execute library regressions across the active v3 runtime, presentation, tooling, configuration, and diagnostics packages (including `grow-runtime`, `diagnostics`, `pager-render`, `tty-utils`, `test-support`, `pager`, `pager-minimal`, `agent`, `tools`, `tool-types`, `tool-runtime`, `tool-protocol`, `config`, `config-types`, `client-support`, `markdown`, `hooks`, `mcp`, `sandbox`, `update`, `paths`, `version`, `crash-handler`, `fast-worktree`, `grow-gix-status`, `hunk-tracker`, and `sqlite-journal`), execute `cli --bin grow` unit tests, run `grow-runtime --test e2e_runtime`, `crash-handler --test ownership`, and `pager --test settings_e2e`, and run verified single-process Pager PTY regressions (including detached background-process reaping on exit via `background_task_reaped_on_quit`). Their failures SHALL block release publication through the same existing gate.

#### Scenario: Runtime defect regression fails
- **WHEN** a dependency boundary violation, runtime E2E failure, crash-handler ownership failure, diagnostics/timer/process-group regression, `cli --bin grow` unit failure, or Settings E2E regression fails on the pinned release commit
- **THEN** Core fails and the existing release dependency prevents publication.

#### Scenario: Detached background process reaping on exit
- **WHEN** the release CLI is built and the selected interactive PTY regressions run
- **THEN** the exact ignored `background_task_reaped_on_quit` PTY regression proves detached background shell tasks are reaped when the pager exits on signal; failure blocks the same Core gate.

### Requirement: Release native smoke and cross-platform gates exercise the v3 single-process binary
Both the cross-platform native coordination gate (`.github/workflows/local-coordination.yml` across macOS, Linux, and Windows) and the per-platform release asset smoke steps in `.github/workflows/build-one.yml` SHALL validate the real `grow` binary with a hermetic, stdlib-only loopback regression (`scripts/test_cli_smoke.py`) covering CLI identity, `doctor --json`, headless `-p` local tool execution and in-process subagent spawning/observation, persisted session listing and cold `--resume`, and atomic multi-agent transcript export with no-replace collision rejection. The cross-platform native gate SHALL also execute platform-independent `grow-runtime`, `pager`, and `pager-minimal` coordination and transcript-export regressions (preserving `inputs.process_only` opt-out for library steps on manual dispatch).

#### Scenario: Native binary smoke validates end-to-end v3 lifecycle
- **WHEN** `.github/workflows/build-one.yml` or `.github/workflows/local-coordination.yml` runs `scripts/test_cli_smoke.py --binary <grow>`
- **THEN** the script exercises `--version`, `version --json`, `doctor --json`, a loopback headless turn with `read_file` and `conversation_spawn`/`conversation_observe`, `sessions list`, cold `--resume`, and `export` (including rejecting overwrite of an existing export directory) without invoking any external model API or removed v2 ACP daemon.

#### Scenario: Cross-platform coordination and export regression fails
- **WHEN** a `grow-runtime` multi-conversation/trajectory regression, `pager`/`pager-minimal` coordination regression, `export_cmd` publication test, or `scripts/test_cli_smoke.py` fails on Linux, macOS, or Windows
- **THEN** the native coordination gate or platform build smoke fails and blocks release publication.

### Requirement: Windows session storage gate covers v3 Solaris volumes, drafts, and atomic publication
The Windows session storage workflow (`.github/workflows/windows-session-storage.yml`) SHALL filter `pull_request` and `push` triggers on active v3 storage, draft, export, atomic-config, and path-boundary sources (`crates/grow-runtime/src/storage.rs`, `crates/grow-runtime/tests/e2e_runtime.rs`, `crates/codegen/pager/src/local_drafts.rs`, `crates/codegen/pager/src/export_cmd.rs`, `crates/codegen/config/src/fs_atomic.rs`, `crates/codegen/config/src/paths.rs`, `crates/codegen/paths/**`) alongside direct Cargo/script inputs, and its path-independent `workflow_call` release gate SHALL prove v3 Solaris per-session volume locking/fork/atomic deletion (`grow-runtime`), Windows no-replace local draft quarantine and rekeying (`pager::local_drafts`), cross-platform export publication (`pager::export_cmd`), and atomic config locking (`config::fs_atomic`) via exact Cargo test selections.

#### Scenario: Windows storage source change triggers storage regression
- **WHEN** a commit modifies v3 session storage, draft/export publication, atomic config writes, `GrowPaths` / `paths`, or direct build/script inputs
- **THEN** `.github/workflows/windows-session-storage.yml` triggers on `pull_request` and `push` to `main`, and every exact Cargo test selection runs on `windows-2025`.

#### Scenario: Windows storage release gate fails on volume or publication defect
- **WHEN** a Solaris per-session volume lock/delete/fork, shadow-git checkpoint, local-draft no-replace quarantine, export publication, or config file-lock test fails on the validated release commit
- **THEN** the Windows storage gate fails and blocks release publication.

### Requirement: Release notes live at a crate-independent repository path
Official release publication (`.github/workflows/release.yml`) and local release preflight (`scripts/validate-release.sh`) SHALL both resolve versioned release notes from `changelogs/${version}.md`, and automated workflow contract tests (`scripts/tests/test_release_regression_contract.py`) SHALL fail closed if workflow files or release validation scripts drift to removed crate paths, invalid Cargo/cross/`run_exact_cargo_test.py` package targets (including `--lib` on bin-only packages), broken Windows trigger paths, invalid YAML (fail-closed on POSIX), missing smoke scripts, or missing `if: always()` private-dependency cache scrubbing.

#### Scenario: Release notes path and workflow targets stay synchronized
- **WHEN** `python3 -m unittest discover -s scripts/tests` runs locally or in CI
- **THEN** contract tests verify that `.github/workflows/release.yml` and `scripts/validate-release.sh` agree on `changelogs/${version}.md`, every Cargo/cross/`run_exact_cargo_test.py` package target in `.github/workflows/*.yml` exists in `cargo metadata` (with a matching `lib` target whenever `--lib` is used), every Windows trigger path pattern matches repository files, all workflow YAML files parse cleanly, every `Swatinem/rust-cache` + `fetch-cargo-deps.sh` workflow retains `if: always()` `--scrub-cache`, and zero references to deleted v2 crates or removed ACP scripts remain.
