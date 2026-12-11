## REMOVED Requirements

### Requirement: Host-only `worktree_land` lands subagent worktree changes with rewind safety
**Reason**: Worktree landing no longer captures a workspace rewind checkpoint.
**Migration**: Root conversations continue to review, apply, or discard isolated worktree changes through `worktree_land`.

## ADDED Requirements

### Requirement: Host-only `worktree_land` lands isolated subagent worktree changes
Grow SHALL expose a root-only `worktree_land(action: "diff" | "apply" | "discard", conversation_id)` tool that validates the child's authoritative worktree metadata, applies changes cleanly or preserves the worktree on conflict, and removes the child worktree on `apply` success or `discard`.

#### Scenario: Landing a subagent worktree applies changes and cleans up
- **WHEN** the root conversation calls `worktree_land(action="apply", conversation_id=child)`
- **THEN** Grow applies the child's tracked and untracked changes into `base_cwd` and cleans up the child worktree upon success.
