## ADDED Requirements

### Requirement: Isolated worktree subagents cannot write outside their assigned worktree
When a child conversation runs in an isolated worktree (`effective_cwd != base_cwd`), Grow's built-in file-edit tools SHALL enforce a hard path fence rejecting any resolved target path outside `effective_cwd` (`403 worktree-escape-denied`), and git worktree creation failure for an isolated subagent SHALL fail closed rather than silently falling back to the parent checkout.

#### Scenario: Subagent absolute path targeting parent checkout is rejected
- **WHEN** an isolated worktree subagent invokes `write`, `edit_file`, `search_replace`, `hashline_edit`, or `apply_patch` targeting an absolute path inside the parent checkout `base_cwd`
- **THEN** Grow rejects the call with `worktree-escape-denied` before modifying disk.

### Requirement: Host-only `worktree_land` lands subagent worktree changes with rewind safety
Grow SHALL expose a root-only `worktree_land(action: "diff" | "apply" | "discard", conversation_id)` tool that validates the child's authoritative worktree metadata, captures a shadow-git `/rewind` checkpoint on `base_cwd` before `apply`, applies changes cleanly or preserves the worktree on conflict, and removes the child worktree on `apply` success or `discard`.

#### Scenario: Landing a subagent worktree captures a pre-apply rewind checkpoint
- **WHEN** the root conversation calls `worktree_land(action="apply", conversation_id=child)`
- **THEN** Grow captures a shadow-git checkpoint on `base_cwd` before applying the child's tracked and untracked changes, applies them into `base_cwd`, and cleans up the child worktree upon success.
