## ADDED Requirements

### Requirement: User-facing storage locations reflect the tiered Grow home layout
CLI and TUI diagnostics, draft recovery, clipboard fallback, disk usage reporting (`grow du`), and update downloads SHALL target the tiered `$GROW_HOME/{bin,state,cache,logs}` paths without creating stray files in `$GROW_HOME` root.

#### Scenario: Read-only grow doctor and grow du leave clean GROW_HOME untouched
- **WHEN** a user runs `grow doctor` or `grow du` against an empty or missing `$GROW_HOME`
- **THEN** neither command creates `state/`, `cache/`, `logs/`, or `bin/` subdirectories on disk.
