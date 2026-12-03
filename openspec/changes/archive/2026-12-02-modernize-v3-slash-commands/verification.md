# Verification — `modernize-v3-slash-commands`

Date: 2026-12-02

## 1. Automated Test Suite

| Package / Target | Command | Result | Notes |
|---|---|---|---|
| Foundation crates | `cargo test --offline -p tool-types -p diagnostics -p config-types -p tools -p agent -p grow-runtime --lib` | **PASS** | Memory crate/tools/config/logs removed; new `RuntimeController` snapshot & slash APIs verified |
| `pager-render` | `cargo test --offline -p pager-render --lib` | **PASS** | Memory block/icon cleanup clean |
| `pager --lib` | `cargo test --offline -p pager --lib` | **6637 passed** (1 parallel theme-global flake `quote_line_selection_excludes_bar_prefix`, passed 2/2 in isolated rerun `cargo test --offline -p pager --lib quote_line_selection_excludes_bar_prefix`) | Verified `slash_command_executed_receipt_renders_success_command_notice`, `auto_mode_available()` fix, converged command catalog |
| `pager` integration | `cargo test --offline -p pager --test settings_e2e --test grow_home_paths` | **PASS** (`settings_e2e`: 235 passed; `grow_home_paths`: 2 passed) | Settings & path contracts intact |
| `pager-minimal` | `cargo test --offline -p pager-minimal -- --test-threads=1` | **PASS** (105 passed; serial avoids pre-existing `TERMINAL_NATIVE_LOCK` global static race) | `MemorySearch` block removal verified |
| `cli` | `cargo test --offline -p cli --bin grow --test mcp_doctor` | **PASS** | Memory CLI subcommand & flags removed |
| Binary build | `cargo build --offline --bin grow` | **PASS** | Fresh `target/debug/grow` built cleanly |

## 2. Live CLI & PTY Verification (`target/debug/grow` in isolated `GROW_HOME`)

Verified against freshly compiled `target/debug/grow` with isolated temporary `GROW_HOME` and seeded user skill (`demo-skill`):

- **Memory removal (CLI)**: `grow --help` contains no `memory` subcommand, `--experimental-memory`, or `--no-memory`; passing `--experimental-memory` or `--no-memory` fails immediately via clap.
- **P0 Solaris v3 capability hydration (PTY)**:
  - `/loop` visible in slash completion (proves `available_tools` hydrated from `SessionRuntimeSnapshot`).
  - `/goal` visible and `/goal set Ship v3 clean` dispatches live through `Effect::ExecuteSlashCommand` → `RuntimeController::execute_goal_slash_for`.
  - `/demo-skill` (user skill) and `/deep-research` (discovered workflow) appear dynamically in slash completion.
- **P1/P2 Catalog convergence & dead-code removal (PTY)**:
  - Active converged commands present: `/dashboard`, `/extensions` (modal opens cleanly without `disable_plugins` block), `/workflow`, `/usage` (`/usage info` opens modal), `/permission`, `/behavior`.
  - Retired commands absent: `/remember`, `/release-notes`, `/agents`, `/workflow-run`, `/context`, `/session-info`, `/always-approve`, `/normal`, `/clarify`.

## 3. OpenSpec Validation

Run `openspec validate --all --strict --no-interactive` before and after `openspec archive modernize-v3-slash-commands --yes`.
