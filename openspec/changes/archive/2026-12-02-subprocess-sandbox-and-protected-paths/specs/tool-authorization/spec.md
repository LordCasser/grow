## ADDED Requirements

### Requirement: Host Protected-Path Gate governs agent file-tool writes into `$GROW_HOME`
Built-in file-edit tools (`write`, `write_file`, `edit_file`, `search_replace`, `hashline_edit`, and every target path in `apply_patch`) SHALL be classified after symlink-resolving canonicalization before any `always-approve`, `auto`, session `allow_all_edits`, or static `allow` shortcut can bypass review.

#### Scenario: Internal trust, executable, and state paths are unconditionally denied
- **WHEN** an agent invokes any built-in file-edit tool targeting `$GROW_HOME/trust.toml`, `$GROW_HOME/bin/**`, `$GROW_HOME/cache/**`, `$GROW_HOME/logs/**`, `$GROW_HOME/state/**` (outside the conversation's own assigned worktree checkout), or a workspace symlink resolving to any of those paths, even in `always-approve` mode
- **THEN** the approval gate immediately returns `Deny` without modifying disk.

#### Scenario: Config and extension edits require explicit Diff approval and transactional TOML validation
- **WHEN** an agent invokes a built-in file-edit tool targeting `$GROW_HOME/config.toml`, `$GROW_HOME/AGENTS.md`, `$GROW_HOME/{agents,skills,hooks,workflows,rules,logo}/**`, or `<cwd>/.grow/**` under `always-approve`, `auto`, or `allow_all_edits_in_session`
- **THEN** the approval gate unconditionally requires interactive user Diff approval (`ProtectedEditPermission`, marked `non_bypassable` so neither TUI `always-approve`, session-wide allow options, nor headless `always-approve` auto-approve it); when an approved edit targets `$GROW_HOME/config.toml`, the host validates TOML syntax under the cross-process config file lock, preserves Unix permissions (`0o600` default), and atomically rolls back if the resulting file is invalid TOML.
