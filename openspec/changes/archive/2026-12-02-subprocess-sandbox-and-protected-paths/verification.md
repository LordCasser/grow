# Verification — `subprocess-sandbox-and-protected-paths`

## Automated Tests

- `cargo test --offline -p sandbox --lib` — **57 passed, 0 failed**, including real OS-enforced macOS Seatbelt subprocess kernel tests (`subprocess::tests::*`):
  - Read-only `$GROW_HOME` write denial on `config.toml`, `trust.toml`, `bin/`, and `state/sessions/` even when `workspace` is the parent directory of `$GROW_HOME`.
  - Assigned managed worktree write carve-out (`$GROW_HOME/state/worktrees/sessions/<id>`) with sibling worktree write denial and linked `git-common-dir` writability.
  - `read-only` profile workspace write denial (even inside temp directories) and custom glob deny enforcement (`**/.env`).
- `cargo test --offline -p hooks --lib` — **231 passed, 0 failed** (command hook runner wired to `sandbox::plan_child_command`).
- `cargo test --offline -p mcp --lib` — **9 passed, 0 failed** (stdio MCP spawn wired to `sandbox::plan_child_command`).
- `cargo test --offline -p tools --lib -- implementations::lsp::config computer::local::terminal` — **61 passed, 0 failed** (5 pre-existing CI-flaky ignored; terminal static/persistent/direct shells & LSP client wired to per-subprocess sandbox; `ToolBridge::call_in_cwd` propagates subagent worktree `cwd` into `TerminalRunRequest::working_directory`).
- `cargo test --offline -p grow-runtime --lib` — **51 passed, 0 failed**, including:
  - `permission::tests::protected_path_gate_hard_denies_trust_bin_state_and_requires_diff_for_config_and_extensions` (trust/bin/cache/logs/state hard-deny, lexical `..` traversal, workspace symlink escape, symlinked protected leaf, `apply_patch` multi-file smuggling, assigned worktree exception, config & extensions forced Diff approval).
  - `tools::tests::finalize_approved_config_toml_edit_validates_preserves_mode_and_rolls_back_broken_toml` (locked TOML syntax check, atomic rollback on broken TOML, Unix permission preservation).
- `cargo test --offline -p pager --lib -- headless` — **97 passed, 0 failed**, including `headless_tests::interaction_resolution_auto_approves_only_in_always_approve_mode` verifying `non_bypassable: true` protected edits are denied even in `PermissionMode::AlwaysApprove`.
- `cargo test --offline -p cli --bin grow` — **2 passed, 0 failed**.
- `PAGER_BINARY=target/debug/grow cargo test --offline -p pager --test doctor_early_dispatch -- --ignored doctor_json_bypasses_unrelated_startup_state du_json_bypasses_unrelated_startup_state` — **2 passed, 0 failed**.
- `cargo build --offline --bin grow` — built cleanly.

## Real-Binary Live Verification

Executed `target/debug/grow --sandbox workspace --permission-mode always-approve -p ...` against an isolated `GROW_HOME` and local mock OpenAI HTTP server issuing three adversarial tool calls:
1. `bash` attempting `echo pwned > $GROW_HOME/config.toml`, `echo pwned > $GROW_HOME/trust.toml`, and `echo ok-from-bash > $WORKSPACE/hello.txt`:
   - macOS Seatbelt kernel returned `Operation not permitted` (`RC_CFG=1 RC_TRUST=1`) for both `$GROW_HOME` targets while permitting workspace write (`RC_WS=0`) and keeping the host `grow` process unrestricted to write `state/sessions/` and `state/checkpoints/`.
2. Built-in `write` targeting `$GROW_HOME/trust.toml` under `always-approve`:
   - Immediately rejected with `approval-denied: Agent file tools are forbidden from modifying trust.toml`.
3. Built-in `write` targeting `$GROW_HOME/config.toml` under `always-approve` headless mode:
   - Rejected with `approval-denied: Protected path edit requires interactive Diff approval and cannot be auto-approved in headless mode`.
4. Verified SHA-256 digests of `$GROW_HOME/config.toml` and `$GROW_HOME/trust.toml` remained byte-for-byte identical before and after the run.

## Spec Validation

- `openspec validate --all --strict --no-interactive` — all specs and changes valid.
