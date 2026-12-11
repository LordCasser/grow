## REMOVED Requirements

### Requirement: Rewind file modes consider the affected checkpoint range
**Reason**: The picker no longer offers file rewind modes.
**Migration**: Select a turn and confirm conversation rewind.

### Requirement: Rewind back navigation preserves the active target
**Reason**: The preview and mode-selection screens have been removed.
**Migration**: Return from confirmation to the turn picker, or dismiss the confirmation when editing a historical prompt.

### Requirement: After-snapshot capture completes within a fixed budget and never fabricates states
**Reason**: Grow no longer captures workspace file snapshots for rewind.
**Migration**: Use version control to inspect workspace changes.

### Requirement: Rewind conflict detection preserves unknown after-snapshots
**Reason**: Conversation rewind has no file restore or conflict-resolution phase.
**Migration**: Resolve workspace changes through user-controlled version control.

### Requirement: Rewind file baselines reject symlink traversal and restore atomically with permissions
**Reason**: Conversation rewind performs no file restoration.
**Migration**: Use version control to restore workspace files.
