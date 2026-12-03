## ADDED Requirements

### Requirement: Rewind file baselines reject symlink traversal and restore atomically with permissions
`/rewind` workspace file baseline capture and restoration SHALL inspect paths without following symlinks, refuse to capture or overwrite symlinks, preserve Unix file permission bits across restore, replace restored files atomically, and delete consumed baseline records only after their file restorations succeed.

#### Scenario: Symlink placed at a tracked path is refused during rewind
- **WHEN** a tracked workspace path is replaced with a symlink pointing outside the workspace and `/rewind` attempts to restore that safe point
- **THEN** restoration returns an error and the external symlink target remains byte-for-byte untouched.

#### Scenario: Executable file mode survives rewind restoration
- **WHEN** a `0755` script is recorded at a safe point, subsequently modified or deleted, and then restored by `/rewind`
- **THEN** the restored file matches the original bytes and retains `0755` permissions.
