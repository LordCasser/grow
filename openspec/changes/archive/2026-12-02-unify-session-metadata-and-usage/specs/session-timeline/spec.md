## ADDED Requirements

### Requirement: Engine metadata is the sole source of truth for Grow session metadata
Grow SHALL store session metadata (`cwd`, `title`, `manualTitle`, `worktreeBranch`, `worktreePath`, `forkedFrom`, `model`, `reasoningEffort`, `agentName`, `sandboxProfile`, `gitHead`, `behavior`, `permissionMode`, `lastPrompt`, bounded `goalState`) exclusively in Solaris `session:meta.metadata` via `CreateSessionOptions`, `ForkSessionOptions`, and `Session::update_metadata` (clamped within the 16 KiB UTF-8 limit), and SHALL NOT create or read a separate host `meta.json` file.

#### Scenario: Lock-free session listing, inspection, and offline rename
- **WHEN** Grow lists sessions, resolves a `/resume` title or saved sandbox profile, searches sessions, or exports/replays a trace
- **THEN** it reads session summaries and metadata lock-free via Solaris `list_session_summaries()`, `inspect_session().view()`, or `journal.jsonl` `session:meta.metadata` without opening a write lock or creating `meta.json`; renaming a session updates `session:meta.metadata` via `Session::update_metadata` (directly when open, or through a locked maintenance session when offline, surfacing `VolumeLocked` if held by another process).

#### Scenario: Forked worktree session preserves live root working directory
- **WHEN** a session is forked into a new worktree (`fork_session`)
- **THEN** the child session receives complete updated `session:meta.metadata` (including new `cwd` and worktree fields), and root `"main"` spawn resolution and root `Stop`/`Goal` hooks use the session's live `cwd` rather than stale inherited `conversation:main.metadata.cwd`.
