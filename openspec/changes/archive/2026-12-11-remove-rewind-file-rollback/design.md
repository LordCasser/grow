# Design: Pure Conversation Timeline `/rewind`

## Architectural Boundary

- **Conversation History Authority**: `/rewind` exclusively rewinds the Solaris session timeline (`Session::rewind(point_id, None, None)`), invalidates stale recap epochs, clamps `GoalState` token baselines when cumulative session usage drops, and rehydrates branch-scoped `OverrideScope::Session` overrides and MCP tool visibility.
- **Filesystem Authority**: Grow performs zero automatic workspace directory snapshotting on tool calls and never mutates or deletes workspace files during `/rewind`. Users manage source rollback via their own VCS or `grow --worktree` (`fast-worktree` CoW isolation).

## Runtime & Storage Simplification

1. **`crates/grow-runtime/src/storage.rs` & `crates/codegen/config/src/paths.rs`**:
   - Delete `ShadowGitCheckpoints`, `workspace_checkpoint_hash`, `fork_session_checkpoints`, `delete_session_checkpoints`, and `GrowPaths::checkpoint_repo_dir`.
   - `delete_session_via_server` continues cleaning up Solaris session volumes and `$GROW_HOME/state/session-files/<sid>/` without spawning shadow `git` subprocesses.
2. **`crates/grow-runtime/src/tools.rs`**:
   - Remove `file_snapshots` from `SessionToolGate` and remove pre-tool checkpoint capture from `wrap_native_tool` and `worktree_land`.
3. **`crates/grow-runtime/src/controller.rs`**:
   - `rewind_session` / `rewind_session_for` rewind the Solaris conversation timeline directly and return `SessionRuntimeSnapshot` without any file preview or file checkout pass.

## TUI `/rewind` Interaction Flow

- Selecting a turn in `/rewind` (`RewindPhase::Picker`) or submitting an inline prompt edit transitions directly to conversation-rewind confirmation (`RewindPhase::Confirm`) without a `ModeSelect` file/conversation split or a `Previewing` background task.
- The confirmation view explicitly states that workspace files on disk are left unchanged (`Workspace files on disk will not be modified.`).
- Picker rows render clean turn prompt previews without synthetic file-snapshot counts.

## Windows release gate

Select the existing `rewind_session_rewinds_conversation_timeline_and_preserves_workspace_files` controller test in place of the two retired checkpoint tests. Include `controller.rs` in the workflow triggers. Keep the existing Solaris historical fork and atomic deletion regression.
