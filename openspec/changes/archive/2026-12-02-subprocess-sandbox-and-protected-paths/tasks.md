## Tasks

### 1. Per-Subprocess Dynamic OS Sandbox (`sandbox`)
- [x] 1.1 Expose macOS Seatbelt glob/path deny helpers from `crates/codegen/sandbox/src/deny/` and implement `crates/codegen/sandbox/src/subprocess.rs` (`install_subprocess_policy`, `ChildSandboxSpec`, `resolve_git_common_dirs`, `sandboxed_tokio_command`, `sandboxed_std_command`) with read-only `$GROW_HOME`, assigned-worktree carve-out, linked `git-common-dir` writability, custom exact/glob denies, and child network restriction.
- [x] 1.2 Add real OS-enforced subprocess sandbox tests in `sandbox` verifying that child processes can read `$GROW_HOME`, can write `workspace`, assigned worktree, and linked `git-common-dir`, and are kernel-denied from writing `$GROW_HOME/{config.toml,trust.toml,bin/,state/sessions/}` (even when `workspace == $HOME`).

### 2. Wire All Child Spawn Surfaces (`tools`, `hooks`, `mcp`)
- [x] 2.1 Wire `sandbox::sandboxed_tokio_command` into `tools/src/computer/local/terminal.rs` (static shell, persistent shell, direct shell) and `sandbox::sandboxed_std_command` into `tools/src/implementations/lsp/client.rs`.
- [x] 2.2 Add `sandbox` dependency and wire `sandbox::sandboxed_tokio_command` into `hooks/src/runner/command.rs` and `mcp/src/stdio.rs`.

### 3. Host Protected-Path Gate & Startup Policy Switch (`grow-runtime`)
- [x] 3.1 Switch `grow-runtime/src/config.rs::apply_startup_sandbox` from host-process `SandboxManager::apply` to `sandbox::install_subprocess_policy` (preserving fail-closed startup behavior).
- [x] 3.2 Implement `classify_protected_edit_path` & `extract_all_edit_target_paths` (including `apply_patch` multi-file parsing and symlink canonicalization) in `grow-runtime/src/permission.rs`, enforce unconditional `HardDeny` and non-bypassable `ProtectedEditPermission` Diff approval in `grow-runtime/src/tools.rs`, and wrap approved `$GROW_HOME/config.toml` edits with locked TOML syntax verification + atomic rollback + mode preservation.

### 4. Tests, Documentation & Verification
- [x] 4.1 Add unit tests for `classify_protected_edit_path` (including symlink escapes, `apply_patch` smuggling, assigned worktree exception, and `AlwaysApprove`/`Auto` non-bypassability) and transactional `config.toml` rollback on invalid TOML.
- [x] 4.2 Update `docs/architecture/README.md`, `crates/grow-runtime/README.md`, and `crates/codegen/pager/docs/user-guide/18-sandbox.md`; verify `sandbox`, `hooks`, `mcp`, `tools`, `grow-runtime`, `cli`, and live `grow` binary; record `verification.md`, validate, and archive.
