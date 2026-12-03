# Proposal: Subprocess Kernel Sandbox and Host Protected-Path Gate (Stage 5)

## Why

Grow currently applies OS sandboxing irreversibly to the host `grow` process itself at startup. That forces `$GROW_HOME` to remain writable in the kernel sandbox (allowing every child `bash`, hook, MCP, and LSP process to modify `$GROW_HOME/config.toml`, `$GROW_HOME/trust.toml`, `$GROW_HOME/bin/`, and `$GROW_HOME/state/`), pins the writable workspace to the initial startup `cwd` (breaking multi-session `/dashboard` switching and per-subagent linked worktrees), and prevents the user from approving legitimate host file-tool edits to `$GROW_HOME/config.toml` without relaxing kernel protection on subprocesses.

Moving kernel isolation to every spawned subprocess (`bash`, `hooks`, `MCP`, `LSP`) with dynamic per-child writable scoping (`effective_cwd` + `git-common-dir` + temp dirs, `$GROW_HOME` strictly kernel read-only) while enforcing a non-bypassable Host Protected-Path Gate on Grow's built-in file tools cleanly solves all three problems without introducing an extra broker process.

## What Changes

- **Per-subprocess dynamic OS sandbox (`sandbox`, `tools`, `hooks`, `mcp`)**:
  - Replace host-process self-sandboxing at startup with `sandbox::install_subprocess_policy(profile, workspace)` (fail-closed on unknown/invalid profile or unsupported enforcement when required).
  - Resolve dynamic per-child writable roots for every spawned child (`bash`/shell, `hooks`, `MCP` stdio, `LSP` stdio): `effective_cwd` (including linked worktree checkouts under `$GROW_HOME/state/worktrees/sessions/<...>`), auto-resolved `gitdir`/`commondir` when `effective_cwd` is a linked git worktree, and temp dirs (`$TMPDIR`, `/tmp`, `/var/tmp`).
  - Enforce `$GROW_HOME` strictly **kernel read-only** for all subprocesses (carving out only the single assigned worktree checkout when `effective_cwd` is under `state/worktrees/sessions/`), enforce custom profile `deny` paths & globs, and block child network on `read-only`/`strict`/`restrict_network = true` across both macOS (Seatbelt `/usr/bin/sandbox-exec`) and Linux (`bwrap` + `child_net` seccomp).
- **Non-bypassable Host Protected-Path Gate (`grow-runtime`)**:
  - Classify every target path of built-in file-edit tools (`write`, `write_file`, `edit_file`, `search_replace`, `hashline_edit`, and every file path parsed from `apply_patch`) after symlink-resolving ancestor canonicalization:
    - **Hard-deny** (`ApprovalDecision::Deny`): `$GROW_HOME/trust.toml`, `$GROW_HOME/bin/**`, `$GROW_HOME/cache/**`, `$GROW_HOME/logs/**`, and `$GROW_HOME/state/**` (except the conversation's own active worktree checkout under `state/worktrees/sessions/<...>`).
    - **Forced Diff approval** (`ApprovalDecision::RequireApproval` with `ProtectedEditPermission` + Unified Diff, never auto-approved even in `always-approve`, `auto`, or `allow_all_edits_in_session`): `$GROW_HOME/config.toml`, `$GROW_HOME/AGENTS.md`, `$GROW_HOME/{agents,skills,hooks,workflows,rules,logo}/**`, and `<effective_cwd>/.grow/**`.
  - Wrap approved built-in edits to `$GROW_HOME/config.toml` behind the cross-process config file lock with post-edit TOML syntax verification (rolling back atomically on syntax error) and Unix mode preservation (`0o600` default), letting `live_config` hot-reload the change cleanly.

## Impact

- Modified crates: `sandbox`, `hooks`, `mcp`, `tools`, `grow-runtime`.
- Updated specs: `sandbox-boundary`, `tool-authorization`.
- Updated developer & user docs: `docs/architecture/README.md`, `crates/grow-runtime/README.md`, `crates/codegen/pager/docs/user-guide/18-sandbox.md`.
