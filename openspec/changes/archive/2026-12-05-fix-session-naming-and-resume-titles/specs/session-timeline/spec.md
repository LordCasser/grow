## ADDED Requirements

### Requirement: Canonical session metadata title resolution includes Goal objectives
`GrowSessionMeta::resolved_title(&self) -> Option<&str>` SHALL serve as the single authoritative title resolution rule across runtime snapshots, session listing, search, CLI `grow --resume` / `grow --continue`, and export projections, resolving in strict precedence: persisted `title` -> `goal_state.objective` -> `last_prompt`, ignoring empty/whitespace-only strings and the internal `"Untitled session"` placeholder while preserving raw borrowed string content. `GrowSessionMeta::display_title(&self)` SHALL delegate to `resolved_title().unwrap_or("New session")`, and `search_sessions_in` SHALL match `goal_state.objective` alongside `id`, usable `title`, and usable `last_prompt` in metadata search.

#### Scenario: Legacy Goal-only session on disk resolves its Goal objective across resume and snapshot
- **WHEN** an existing persisted session has `title = None`, `last_prompt = None`, and `goal_state = Some(GoalState { objective: "Implement OpenSpec tasks", .. })`
- **THEN** `GrowSessionMeta::resolved_title()` returns `Some("Implement OpenSpec tasks")`, `GrowSessionMeta::display_title()` returns `"Implement OpenSpec tasks"` instead of `"New session"`, `search_sessions_in` matches words in the objective without scanning `journal.jsonl`, `select_by_title` matches the session, and `build_runtime_snapshot` derives a single-line bounded title from the objective instead of `"Untitled session"`.

#### Scenario: Blank and Untitled session placeholders fall through to lower-precedence sources
- **WHEN** a `GrowSessionMeta` record has `title = Some("Untitled session")` or `title = Some("   ")` and a non-empty `goal_state` objective or `last_prompt`
- **THEN** `GrowSessionMeta::resolved_title()` skips the placeholder/blank value and returns the next usable source in precedence order (or `None` when none exists), and `search_sessions_in` does not false-match `"untitled"` against the placeholder.
