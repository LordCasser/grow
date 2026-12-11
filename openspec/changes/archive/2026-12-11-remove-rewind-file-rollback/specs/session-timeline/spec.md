## REMOVED Requirements

### Requirement: Shadow-git `/rewind` checkpoints capture file-edit and shell mutations
**Reason**: Directory-wide bare-Git snapshots cause unbounded filesystem scans in non-Git workspaces (such as `~/`), block async worker threads on synchronous locks, leak uncollected Git objects, cannot bound arbitrary shell side effects, and overwrite concurrent user edits without conflict detection. Workspace isolation belongs to user VCS and `--worktree` (`fast-worktree`).
**Migration**: `/rewind` rewinds Solaris conversation history only; use Git or `grow --worktree` for disposable filesystem state.

### Requirement: Rewind honors requested scope and previews affected workspace files
**Reason**: Conversation rewind replaces the file preview and scope picker.
**Migration**: Confirm `/rewind` to return to a Solaris safe point. Manage workspace changes through user-controlled version control.

### Requirement: Workspace checkpoints exclude Grow machine data
**Reason**: Grow no longer captures or restores workspace snapshots.
**Migration**: The same conversation-only rewind applies in the Grow home directory and in regular workspaces.

## ADDED Requirements

### Requirement: Rewind restores the Solaris conversation timeline
`/rewind` execution SHALL rewind only the Solaris conversation timeline (`Session::rewind`), invalidate stale recap epochs, clamp `GoalState` usage baselines to the rewound session totals, and rehydrate branch-scoped session overrides while leaving all workspace files on disk untouched. Grow SHALL NOT capture shadow-git workspace snapshots before tool execution or mutate workspace files during `/rewind`.

#### Scenario: Conversation rewind preserves workspace edits on disk
- **WHEN** files were created, modified, or deleted during a turn and the user confirms `/rewind` to an earlier turn
- **THEN** Grow rewinds the conversation timeline to the target safe point while leaving all workspace files on disk untouched

#### Scenario: Tool dispatch in non-Git directories incurs zero workspace snapshot scan
- **WHEN** Grow runs in a non-Git directory such as `~/` and dispatches parallel shell or file tools
- **THEN** tools execute immediately without creating a shadow Git repository or scanning the workspace directory tree
