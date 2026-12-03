# Design: Stage 5 — Subprocess Kernel Sandbox & Host Protected-Path Gate

## 1. Per-Subprocess OS Sandbox (`crates/codegen/sandbox/src/subprocess.rs`)

### Startup Policy Installation
- `sandbox::install_subprocess_policy(profile: ProfileName, workspace: &Path) -> anyhow::Result<()>` replaces irreversible host-process `SandboxManager::apply` in `grow-runtime/src/config.rs::apply_startup_sandbox`:
  - Records configured profile name (`set_configured_profile`).
  - When `profile == ProfileName::Off`: marks sandbox inactive and returns `Ok(())`.
  - Validates the profile against `load_sandbox_config(workspace)` (failing closed on unknown custom profile, invalid `extends`, or invalid deny globs).
  - Verifies platform enforcement tooling (`/usr/bin/sandbox-exec` on macOS; `bwrap` or Landlock support on Linux) and fails closed if a profile requiring protection cannot be enforced.
  - Installs `GlobalSandboxState` with `active_profile: Some(profile)`, `applied: true`, `restrict_network_at_known_linux_launches`, preserving `is_active()`, `profile_name()`, `should_auto_allow_bash()`, and `should_restrict_child_network()`.

### Dynamic Per-Child Scope Resolution (`ChildSandboxSpec`)
For each spawned child process given `effective_cwd`:
1. Resolve canonical `effective_cwd` and `grow_home = config::GrowPaths::resolve_or_default()`.
2. Detect linked git worktree (`resolve_git_common_dirs(effective_cwd)`):
   - Walk ancestors from `effective_cwd` to find `.git`.
   - If `.git` is a regular file containing `gitdir: <dir>`, resolve `<dir>` and `<dir>/commondir` (if present), returning both canonical directories so `git` commands inside linked worktrees (`state/worktrees/sessions/<...>`) can update refs/objects/index without opening all of `$GROW_HOME`.
3. Determine writable set:
   - `Workspace` / `Strict` / `Custom`: `effective_cwd` + linked git `gitdir`/`commondir` + temp dirs + custom `read_write` (never implicitly adding `$GROW_HOME`).
   - `ReadOnly`: temp dirs only (neither workspace nor `$GROW_HOME` is writable).
   - `Devbox`: broad top-level writable dirs excluding `/data`, virtual filesystems, and `$GROW_HOME`.
4. Determine managed worktree carve-out:
   - True iff `effective_cwd` is strictly inside `$GROW_HOME/state/worktrees/sessions/` and the profile allows workspace writes.
   - `$GROW_HOME` itself is ALWAYS kernel write-denied to every subprocess; only that specific assigned worktree directory is re-allowed after the `$GROW_HOME` write-deny.

### Platform Command Builders
- `sandbox::sandboxed_tokio_command(program, effective_cwd) -> io::Result<tokio::process::Command>`
- `sandbox::sandboxed_std_command(program, effective_cwd) -> io::Result<std::process::Command>`
- **macOS**: Emits a Seatbelt SBPL profile and launches `/usr/bin/sandbox-exec -p <sbpl> -- <program>` (100% fork-safe, preserves mapped fds 3/4, enforces read-only `$GROW_HOME` with concrete `SEATBELT_WRITE_DENY_ACTIONS`, supports custom exact/glob denies via `deny/glob.rs`, and omits `(allow network*)` when `restrict_network` is true).
- **Linux**: Launches `bwrap` with `--ro-bind / /`, `--dev /dev`, `--proc /proc`, `--bind <rw> <rw>`, `--ro-bind <grow_home> <grow_home>` (plus `--bind <wt> <wt>` for an assigned worktree), `--ro-bind <cache/bwrap-deny-{file,dir}> <denied>` for custom deny paths/globs, `--unshare-net` when `restrict_network` is true, `--`, `<program>` (falling back to direct `Command::new(program)` + `child_net` seccomp when `bwrap` is absent and no custom `deny` requires it).
- Wired into all four child spawn surfaces:
  1. `tools/src/computer/local/terminal.rs` (`bash` static shell, persistent shell, direct shell)
  2. `hooks/src/runner/command.rs` (command hooks)
  3. `mcp/src/stdio.rs` (MCP stdio servers)
  4. `tools/src/implementations/lsp/client.rs` (LSP stdio servers)

## 2. Host Protected-Path Gate (`grow-runtime/src/permission.rs` & `tools.rs`)

- `classify_protected_edit_path(path: &Path, grow_home: &Path, effective_cwd: &Path) -> ProtectedPathDisposition`:
  - Resolves path via `config::canonicalize_grow_path` (follows symlinks on existing ancestors/targets so workspace symlinks pointing into `$GROW_HOME` cannot evade classification).
  - **HardDeny**:
    - `$GROW_HOME/trust.toml`
    - `$GROW_HOME/bin/**`
    - `$GROW_HOME/cache/**`
    - `$GROW_HOME/logs/**`
    - `$GROW_HOME/state/**` unless `effective_cwd` is under `$GROW_HOME/state/worktrees/sessions/` and the resolved target is strictly inside `canonical(effective_cwd)`.
  - **RequireDiffApproval**:
    - `$GROW_HOME/config.toml` (`is_config_toml = true`)
    - `$GROW_HOME/AGENTS.md`
    - `$GROW_HOME/{agents,skills,hooks,workflows,rules,logo}/**`
    - `<effective_cwd>/.grow/**`
- `extract_all_edit_target_paths(tool_name, args, cwd)`:
  - Handles single-file tools (`path` / `file_path` / `target_file`) AND parses every `*** Add File:`, `*** Update File:`, `*** Delete File:`, and `*** Move to:` target inside `apply_patch` payloads.
- Enforcement order in `evaluate_tool_approval`:
  - Runs immediately after `PreToolUse` hooks and BEFORE `AlwaysApprove`, `Auto`, `allow_all_edits_in_session`, and static `allow` rules.
  - Any `HardDeny` target immediately returns `ApprovalDecision::Deny`.
  - Any `RequireDiffApproval` target unconditionally returns `ApprovalDecision::RequireApproval` with `ProtectedEditPermission` + Unified Diff metadata.
- Safe transactional commit for approved `$GROW_HOME/config.toml` edits in `wrap_native_tool`:
  - Acquires `config::fs_atomic::with_config_file_lock(&cfg_path)` around execution, snapshots prior bytes + Unix mode, runs the built-in tool, parses the resulting file via `toml::from_str::<toml::Value>`, atomically restores prior state and returns a tool error if invalid TOML, or atomically rewrites preserving Unix mode (`0o600` default) so the update is fsynced and picked up by `live_config` hot reload.
