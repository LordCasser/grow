## ADDED Requirements

### Requirement: Shadow-git `/rewind` checkpoints capture file-edit and shell mutations
Grow SHALL record `/rewind` workspace checkpoints in a per-workspace bare shadow git repository at `$GROW_HOME/state/checkpoints/<ws-hash>.git` using a per-session `GIT_INDEX_FILE` (`$GROW_HOME/state/session-files/<sid>/checkpoint.index`) and refs `refs/grow/<sid>/<point_id>`, operating under single-writer-per-session semantics without modifying the user's `.git` repository.

#### Scenario: Shell and file-edit mutations revert accurately while preserving gitignored caches
- **WHEN** a session captures a checkpoint for safe point `sp1`, modifies existing files, creates new files via `bash` or file-edit tools, deletes an executable (`0o755`) script, and writes a gitignored build artifact, then rewinds to `sp1`
- **THEN** `/rewind` restores modified and deleted files with their exact original contents and executable permissions, removes newly created non-ignored files, leaves gitignored files and the user's `.git/` directory untouched, and reports the restored and removed paths.

#### Scenario: Adversarial symlink replacement fails safe without touching external target
- **WHEN** a regular file tracked at checkpoint `sp1` is replaced by a symlink pointing outside the workspace and the session rewinds to `sp1`
- **THEN** `/rewind` unlinks the symlink and restores the original regular file without modifying the external symlink target, and genuine symlinks captured in `sp1` are preserved as symlinks rather than dereferenced.

#### Scenario: Fork shares checkpoint history and session deletion prunes refs
- **WHEN** a session with checkpoints is forked into a child session (same workspace or worktree) and the parent session is later deleted
- **THEN** the child session retains rewind capability for inherited safe points under `refs/grow/<child_sid>/*`, and deleting a session prunes its `refs/grow/<sid>/*` namespace.
