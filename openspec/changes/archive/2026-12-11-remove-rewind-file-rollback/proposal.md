# Proposal: Remove Workspace File Rollback from `/rewind`

## Why

1. **Unbounded directory scanning stalls and blocks Tokio workers**: `ShadowGitCheckpoints` executes `git read-tree --empty` followed by `git add -A` against the entire workspace while holding a synchronous `parking_lot::Mutex` inside async tool execution. Opening Grow in a non-Git directory such as `~/` (or a large repository with untracked datasets) stalls even read-only parallel `bash` queries for hundreds of seconds and bloats `$GROW_HOME/state/checkpoints/<ws-hash>.git/objects` without garbage collection.
2. **Leaky abstraction and silent loss of user edits**: Directory-wide bare-Git snapshots cannot bound arbitrary `bash` side effects (mutations outside `cwd`, `.gitignore`d files like `.env`, `.git/` branch/commit mutations, or nested Git repositories recorded as `160000` gitlinks), and because Pager hardcodes `conflicts: Vec::new()`, rewinding workspace files silently deletes or overwrites files that the user created or edited manually in their IDE during the session.
3. **Clean separation of responsibilities**: Solaris already provides atomic, durable conversation timeline rewind (`Session::rewind`), while `fast-worktree` (`--worktree` CoW checkouts and isolated subagent worktrees) provides physical filesystem isolation when users want disposable disk experimentation.

## What Changes

- Remove `ShadowGitCheckpoints`, `fork_session_checkpoints`, `delete_session_checkpoints`, `workspace_checkpoint_hash`, and `GrowPaths::checkpoint_repo_dir` so Grow never creates or scans shadow Git checkpoint repositories before tool execution or during `/rewind`.
- Remove pre-tool workspace snapshot locking from `grow-runtime` (`tools.rs`), ensuring zero pre-tool filesystem scanning or lock contention in `~/`, non-Git directories, and large repositories.
- Simplify `RuntimeController` rewind entrypoints and TUI `/rewind` (`views/rewind.rs`, `dispatch/rewind.rs`, `effects/mod.rs`) to pure conversation-timeline rewind (`Picker -> Confirm -> Execute`, plus inline edit-and-resubmit conversation rewind), retiring `RewindScope::FilesOnly`, file-preview round-trips, and synthetic `"1 files"` picker badges while clearly informing the user that workspace files on disk remain untouched.

## Capabilities

### Modified Capabilities
- `session-timeline`: Retire shadow-git workspace file checkpoints and scope `/rewind` strictly to Solaris conversation timeline state, branch-scoped overrides, and Goal token baseline clamping.
- `client-surfaces`: Remove contracts for the retired file-mode picker, file snapshots, and conflict preview.
- `tool-authorization`: Preserve the root-only worktree landing contract without taking a snapshot first.
- `development-workflow`: Run the existing conversation rewind workspace-preservation regression in the Windows gate. The Solaris historical fork and atomic deletion test continues to cover that storage boundary.

## Impact

- `crates/codegen/config/src/paths.rs`
- `crates/grow-runtime/src/{lib.rs,storage.rs,tools.rs,controller.rs}`
- `crates/grow-runtime/tests/e2e_runtime.rs`
- `crates/codegen/pager/src/{views/rewind.rs,app/actions.rs,app/agent_view/rewind.rs,app/root/dispatch/rewind.rs,app/root/effects/mod.rs}`
- `openspec/backlog.md`
