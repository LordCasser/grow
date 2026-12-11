# development-workflow Specification

## Purpose
定义本项目从此次迁移起采用的 OpenSpec SDD 开发流程。明确当前规范、开发过程和开发者文档的职责，约束变更前的场景设计、最小非行为变更与无关架构债务处理；这是新增治理契约。

## Requirements

### Requirement: Specification authority
项目开发 SHALL 将 openspec/specs 作为已归档行为契约，将 openspec/changes 作为变更过程记录，将 docs 作为开发者阅读说明。

#### Scenario: 文档冲突
- **WHEN** docs、历史审计与当前 spec 描述不一致
- **THEN** 先核对代码证据，在 change 中记录差异并修正规范或实现；不把历史计划直接当成已实现事实。

证据：`AGENTS.md` — `OpenSpec`。

### Requirement: Spec first implementation
改变行为、接口、状态、安全或持久化契约的开发 SHALL 先形成 proposal、delta specs、design 和 tasks，再实施与验证。

#### Scenario: 开始实现行为变化
- **WHEN** 已识别受影响 capability 与调用方
- **THEN** 先写可验证 WHEN/THEN 场景，完成实现和相关验证后归档更新主规范。

证据：`AGENTS.md` — `OpenSpec`。

### Requirement: Minimal nonbehavior change
不改变行为的纯文档、工具维护或纯重构 SHALL 保持最小 change，并在 .openspec.yaml 显式设置 skip_specs: true；不得为通过校验虚构产品需求。

#### Scenario: 修正文档错字
- **WHEN** 确认现有契约不变
- **THEN** 简述理由、影响与验证，不增加无意义 delta；仍保留可追溯 change 记录。

证据：`AGENTS.md` — `skip_specs`。

### Requirement: Separate architecture debt
审计发现的无关架构债务 SHALL 单独登记，不扩入当前实现；长期计划不自动构成开发授权。

#### Scenario: 审计发现额外问题
- **WHEN** 问题与当前 change 验收无关
- **THEN** 登记到 OpenSpec backlog，待明确启动后单独建立 change。

证据：`AGENTS.md` — `backlog`。

### Requirement: Release regression gates are bound to the published source
The release workflow SHALL require its relevant regression suite to succeed on the exact commit validated from the release tag before publishing assets.

#### Scenario: Publish a validated release
- **WHEN** the release workflow validates a tag and publication is requested
- **THEN** it SHALL run reusable regression gates and strict OpenSpec validation against the validated commit, and publish only if validation, build, dispatch guard, and every required gate completed successfully.

#### Scenario: A regression gate does not complete successfully
- **WHEN** a required gate fails, is skipped, or is cancelled
- **THEN** the release workflow SHALL NOT publish assets.

#### Scenario: The release workflow is cancelled after its dependencies finish
- **WHEN** the release workflow is cancelled after its dependencies have completed
- **THEN** the release workflow SHALL NOT publish assets.

### Requirement: Exact Cargo regression selections prove execution
CI SHALL reject exact Cargo test selections that are missing, ambiguous, fail, or execute no test.

#### Scenario: A selected test exists exactly once
- **WHEN** CI selects an exact test name and its ignored status is explicitly requested when applicable
- **THEN** CI SHALL verify one matching test is listed and exactly one test executes successfully.

#### Scenario: A selected test name is stale or does not execute
- **WHEN** an exact selection has no unique listed test or Cargo reports zero executed tests
- **THEN** the regression gate SHALL fail.

### Requirement: Official release binaries identify the validated source
Official release builds SHALL embed the version and seven-character source prefix from the validated immutable release commit across native and container build boundaries. Explicit malformed source metadata SHALL fail the build; release smoke SHALL verify the complete expected version identity.

#### Scenario: Container Git metadata is unavailable
- **WHEN** an official builder receives the validated full RELEASE_COMMIT but Git inside the build environment is missing or cannot read the checkout
- **THEN** the binary reports that commit's seven-character prefix with the validated version rather than unknown

#### Scenario: Explicit build identity changes or is malformed
- **WHEN** RELEASE_COMMIT changes on an existing Cargo target directory or is present but not a full hexadecimal commit
- **THEN** Cargo rebuilds the identity for a valid new value, and malformed input fails compilation without a silent Git/unknown fallback

#### Scenario: Release smoke sees a wrong source identity
- **WHEN** a smoke-tested release binary has the right product version but a missing or wrong source prefix
- **THEN** the smoke gate fails and publication remains blocked

#### Scenario: Ordinary local build without explicit metadata
- **WHEN** RELEASE_COMMIT is absent in a local development build
- **THEN** existing Git-based identity discovery and the Git-unavailable unknown fallback remain available

### Requirement: Exact Cargo regression runners expose bounded phases
The exact Cargo regression runner SHALL distinguish compilation, test enumeration, and test execution; stream command output while a phase is running; and enforce configurable phase deadlines. Cleanup confirmation SHALL describe the process scope actually owned and verified. On Unix, signalling the launched process group, reaping its direct child and observing output EOF SHALL NOT establish that descendants that may have detached into another session have stopped.

#### Scenario: A selected test is compiled and executed
- **WHEN** the runner starts an exact test selection
- **THEN** it SHALL report compilation, enumeration, and execution as separate phases, stream each phase's output as it arrives, and retain exact-name and one-successful-test checks.

#### Scenario: A Cargo phase exceeds its deadline
- **WHEN** compilation, enumeration, or test execution exceeds that phase's configured deadline
- **THEN** the runner SHALL fail with the phase identified, attempt to terminate the command's process tree, and return only after cleanup is confirmed or explicitly reported as unconfirmed.

#### Scenario: The runner is cancelled during a Cargo phase
- **WHEN** the runner receives an interrupt while a Cargo phase is active
- **THEN** it SHALL attempt to terminate the command's process tree, reap the command process, report cancellation and whether cleanup was confirmed, and exit unsuccessfully.

#### Scenario: A descendant keeps an inherited output pipe open after its parent exits
- **WHEN** a Cargo phase's direct child exits but a descendant keeps the merged output pipe open past the phase deadline
- **THEN** the runner SHALL finish cleanup waiting within a bounded interval and fail with an explicit cleanup-unconfirmed result if it cannot confirm the tree has stopped.

#### Scenario: A detached descendant closes inherited output
- **WHEN** a Unix phase is forcibly interrupted after its child created a descendant in another session with no inherited output pipe
- **THEN** bounded process-group signalling and direct-child reaping still run, and the result explicitly reports detached-descendant cleanup as unconfirmed instead of asserting the entire process tree stopped.

#### Scenario: A configured deadline is not finite and positive
- **WHEN** a phase deadline is zero, negative, NaN, or infinite
- **THEN** the CLI SHALL reject the value before starting Cargo.

#### Scenario: The output reader fails while the command exits successfully
- **WHEN** the output pipe reader encounters an I/O error during a Cargo phase
- **THEN** the runner SHALL report the read failure and SHALL NOT treat it as clean end-of-file, even if the command exits successfully.

#### Scenario: Exact selection is absent, ignored without opt-in, or executes no passing test
- **WHEN** enumeration is non-unique, an ignored test was not explicitly enabled, or execution does not prove exactly one successful non-ignored test
- **THEN** the runner SHALL fail even when Cargo exits successfully.

### Requirement: Exact Cargo selections stay pinned to one compiled test executable

Exact Cargo test selection SHALL compile the selected package/target once, identify the unique test executable from Cargo JSON compiler-artifact messages where `profile.test` is true and `executable` is nonempty, and invoke that same executable directly for test enumeration and execution. Cargo diagnostics and progress SHALL remain readable; artifact JSON SHALL NOT obscure the bounded diagnostic tail. Missing or ambiguous executable selection SHALL fail closed. Existing exact-name, ignored-test opt-in, successful execution, phase deadline and process-tree cleanup checks SHALL remain in force.

#### Scenario: One compiled artifact serves all exact-test phases
- **WHEN** a Cargo no-run build produces exactly one test executable
- **THEN** the runner enumerates and executes the selected test through that same executable without invoking Cargo again, and still proves one exact match and one successful test.

#### Scenario: Test executable is missing or ambiguous
- **WHEN** Cargo produces no eligible test executable or produces more than one unique eligible executable
- **THEN** the runner fails before enumeration and execution.

#### Scenario: Artifact JSON is streamed without hiding diagnostics
- **WHEN** the compile stream contains compiler artifacts and compiler messages
- **THEN** artifacts are captured independently of diagnostic-tail size, rendered diagnostics and Cargo progress remain visible, and compiler messages without rendered text retain their raw content.

#### Scenario: Test executable keeps its package working directory
- **WHEN** the selected package is a member below the Cargo workspace root
- **THEN** enumeration and execution run with the package manifest's parent directory as their working directory.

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
The Windows session storage workflow (`.github/workflows/windows-session-storage.yml`) SHALL filter `pull_request` and `push` triggers on active v3 storage, draft, export, atomic-config, and path-boundary sources (`crates/grow-runtime/src/storage.rs`, `crates/grow-runtime/src/controller.rs`, `crates/grow-runtime/tests/e2e_runtime.rs`, `crates/codegen/pager/src/local_drafts.rs`, `crates/codegen/pager/src/export_cmd.rs`, `crates/codegen/config/src/fs_atomic.rs`, `crates/codegen/config/src/paths.rs`, `crates/codegen/paths/**`) alongside direct Cargo/script inputs, and its path-independent `workflow_call` release gate SHALL prove v3 Solaris per-session volume locking/fork/atomic deletion (`grow-runtime`), conversation rewind preserves workspace files (`grow-runtime`), Windows no-replace local draft quarantine and rekeying (`pager::local_drafts`), cross-platform export publication (`pager::export_cmd`), and atomic config locking (`config::fs_atomic`) via exact Cargo test selections.

#### Scenario: Windows storage source change triggers storage regression
- **WHEN** a commit modifies v3 session storage, conversation rewind, draft/export publication, atomic config writes, `GrowPaths` / `paths`, or direct build/script inputs
- **THEN** `.github/workflows/windows-session-storage.yml` triggers on `pull_request` and `push` to `main`, and every exact Cargo test selection runs on `windows-2025`.

#### Scenario: Windows storage release gate fails on volume or publication defect
- **WHEN** a Solaris per-session volume lock/delete/fork, conversation rewind workspace preservation, local-draft no-replace quarantine, export publication, or config file-lock test fails on the validated release commit
- **THEN** the Windows storage gate fails and blocks release publication.

### Requirement: Release notes live at a crate-independent repository path
Official release publication (`.github/workflows/release.yml`) and local release preflight (`scripts/validate-release.sh`) SHALL both resolve versioned release notes from `changelogs/${version}.md`, and automated workflow contract tests (`scripts/tests/test_release_regression_contract.py`) SHALL fail closed if workflow files or release validation scripts drift to removed crate paths, invalid Cargo/cross/`run_exact_cargo_test.py` package targets (including `--lib` on bin-only packages), broken Windows trigger paths, invalid YAML (fail-closed on POSIX), missing smoke scripts, private `solaris-agent` git/secret fetch plumbing, or `aws-lc-sys`/`aws-lc-rs` regressions in `Cargo.lock`.

#### Scenario: Release notes path and workflow targets stay synchronized
- **WHEN** `python3 -m unittest discover -s scripts/tests` runs locally or in CI
- **THEN** contract tests verify that `.github/workflows/release.yml` and `scripts/validate-release.sh` agree on `changelogs/${version}.md`, every Cargo/cross/`run_exact_cargo_test.py` package target in `.github/workflows/*.yml` exists in `cargo metadata` (with a matching `lib` target whenever `--lib` is used), every Windows trigger path pattern matches repository files, all workflow YAML files parse cleanly, `solaris-agent` resolves from public crates.io with zero `aws-lc-sys`/`aws-lc-rs` packages and zero stale private deploy-key/fetch-script workflow references, and zero references to deleted v2 crates or removed ACP scripts remain.
