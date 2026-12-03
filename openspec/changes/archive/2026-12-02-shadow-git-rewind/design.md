# Design: Stage 4 — Per-Workspace Shadow-Git `/rewind` Checkpoints

## 1. On-Disk Storage & Concurrency Model

- **Bare shadow repo per canonical workspace**: `$GROW_HOME/state/checkpoints/<ws-hash>.git` where `<ws-hash>` is the first 16 lowercase hex bytes (32 chars) of `blake3` over the canonicalized workspace path.
- **Per-session index isolation**: Every git command passes `GIT_INDEX_FILE = $GROW_HOME/state/session-files/<sid>/checkpoint.index`. Concurrent sessions on the same workspace never contend on a shared `index.lock`; refs live in distinct namespaces `refs/grow/<sid>/<sanitized_point_id>`.
- **Single-writer per session**: Each session is owned by at most one writable operator (enforced by engine `.lock`); other observers are strictly read-only. Cross-host concurrent writes to the same session are explicitly unsupported.
- **Zero interference with user `.git/`**: Every git invocation passes `--git-dir <shadow_repo> --work-tree <workspace>` plus isolated `-c` overrides (`commit.gpgsign=false`, `core.autocrlf=false`, `core.quotepath=false`, `core.precomposeUnicode=true`, `gc.auto=0` on hot paths) and fixed `GIT_AUTHOR_*` / `GIT_COMMITTER_*` env vars, while `<shadow_repo>/info/exclude` excludes `.git` (plus mirrors workspace `.git/info/exclude` when present).

## 2. Capture, Rewind, Fork & Delete Operations

1. **Lazy Idempotent Capture (`capture_point_if_missing(&mut self, point_id: &str)`)**:
   - Triggered in `grow-runtime/src/tools.rs` immediately before any workspace-mutating tool (`write`, `write_file`, `search_replace`, `hashline_edit`, `edit_file`, `apply_patch`, `bash`, `run_terminal_cmd`, `run_terminal_command`) running in the session's workspace (`effective_cwd == base_cwd`).
   - Short-circuits in O(1) if `point_id` is already cached in memory or `refs/grow/<sid>/<point_id>` already exists in the shadow repo.
   - Runs:
     1. Ensure bare repo exists (`git init --bare --quiet <shadow_repo>` on first capture) and `<shadow_repo>/info/exclude` contains `.git`.
     2. `git read-tree --empty`
     3. `git add -A -- .` (honors workspace `.gitignore`, preserves executable mode `100755` and symlinks `120000`, skips `.git/`)
     4. `git write-tree` -> `<tree_oid>`
     5. `git commit-tree <tree_oid> -m "grow-checkpoint <sid> <point_id>"` -> `<commit_oid>`
     6. `git update-ref refs/grow/<sid>/<point_id> <commit_oid>`
2. **Exact-Diff Rewind (`rewind_to_point(&mut self, point_id: &str) -> io::Result<Vec<PathBuf>>`)**:
   - Resolves `target_tree = git rev-parse --verify refs/grow/<sid>/<point_id>^{tree}` (returns `Ok(Vec::new())` if no checkpoint exists for `point_id`).
   - Snapshots current non-ignored workspace tree into the session index (`read-tree --empty`, `add -A -- .`, `write-tree` -> `current_tree`).
   - Runs `git diff-tree -r --no-renames --name-status -z <target_tree> <current_tree>`:
     - `A` (added after checkpoint): unlink path inside workspace and prune empty parent directories up to workspace root (never touches `.git/` or gitignored directories).
     - `M` / `D` / `T` (modified, deleted, or type-changed such as file replaced with symlink): collect into `restore_paths`.
   - Loads `target_tree` into `GIT_INDEX_FILE` (`git read-tree --reset <target_tree>`) and runs `git checkout-index -f -z --stdin` with `restore_paths`. Git unlinks any conflicting symlink before creating the target regular file, guaranteeing external symlink targets are never written.
   - Returns sorted absolute `Vec<PathBuf>` of restored and removed paths.
3. **Fork (`fork_session_checkpoints`)**:
   - Same workspace: copies all `refs/grow/<parent_sid>/*` to `refs/grow/<child_sid>/*` via `git for-each-ref` + `git update-ref --stdin` (zero blob copies).
   - Different workspace (e.g. forked into a new worktree): initializes child shadow repo and runs `git fetch --no-tags <parent_shadow> +refs/grow/<parent_sid>/*:refs/grow/<child_sid>/*`.
4. **Delete (`delete_session_checkpoints`)**:
   - Removes all `refs/grow/<sid>/*` in the session's workspace shadow repo via `git for-each-ref` + `git update-ref --stdin` before removing `state/session-files/<sid>/`.

## 3. Retiring `SafePointFileSnapshots`

- Remove `SafePointFileSnapshots`, `FileBaselineState`, `TurnBaselineRecord`, and `file-baselines/` directory creation completely (zero backward compatibility).
