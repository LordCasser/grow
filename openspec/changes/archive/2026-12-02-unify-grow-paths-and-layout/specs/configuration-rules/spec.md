## ADDED Requirements

### Requirement: Grow home path resolution uses a single pure-value GrowPaths contract
All crates resolving user-global Grow locations SHALL use `config::GrowPaths` with one consistent canonicalization rule (`$GROW_HOME` if set and non-empty, else `$HOME/.grow`, canonicalized via `dunce::canonicalize` on the root or deepest existing ancestor). Resolving `GrowPaths` SHALL NOT create directories on disk; startup directory creation SHALL happen explicitly via `GrowPaths::ensure_layout()` prior to sandbox enforcement while read-only subcommands (`grow du`, `grow doctor`) remain side-effect-free.

#### Scenario: User agent and skill discovery honors GROW_HOME
- **WHEN** `GROW_HOME` points to an isolated directory outside `$HOME/.grow`
- **THEN** user `agents/` and `skills/` discovery reads exclusively from `$GROW_HOME/agents` and `$GROW_HOME/skills` rather than `$HOME/.grow`.

#### Scenario: Built-in workflows do not write into user workflows directory
- **WHEN** Grow initializes or discovers workflows for a fresh `$GROW_HOME`
- **THEN** built-in workflows such as `deep-research` are discovered in memory without creating files in `$GROW_HOME/workflows/`, while user or project workflows of the same name override them cleanly.

### Requirement: Grow home separates user config/extensions, executables, pure session engine state, caches, and logs without engine branding
`$GROW_HOME` SHALL organize files into brand-neutral semantic tiers without legacy v2 paths or engine vendor names:
- Root user-authored files and project-symmetrical extensions: `config.toml`, `trust.toml`, `AGENTS.md`, `agents/`, `skills/`, `hooks/`, `workflows/`, `rules/`, `logo/`.
- High-trust executables: `bin/grow`, `bin/vendor/`, and `bin/releases/` (so clearing `cache/` never dangles managed symlinks).
- Durable machine state under `state/`: pure engine session volume `state/sessions/` (`sessions_dir = ""`, containing zero Grow host or tool files), separated per-session Grow host/tool artifacts `state/session-files/<session_id>/`, managed worktrees `state/worktrees/{sessions,pool}/` and `state/worktrees.db`, `state/drafts/`, `state/last-copy.txt`, and `state/slash-mru.json`.
- Rebuildable caches under `cache/`: `cache/completions/`, `cache/version.json`, `cache/docs/`, and fixed-name `cache/bwrap-deny-{file,dir}` placeholders.
- Unified diagnostics under `logs/`: `logs/unified.jsonl`, `logs/hooks.log`, `logs/debug/`, `logs/traces/`, `logs/memtrace/`, `logs/crash/`, and `logs/sandbox-events.jsonl`.

#### Scenario: Creating and running a session keeps the engine session directory pure
- **WHEN** a Grow v3 session is created and writes tool outputs, terminal logs, scratch files, images, or file baselines
- **THEN** `$GROW_HOME/state/sessions/<session_id>/` contains only engine-managed files (`journal.jsonl`, `artifacts/`, `index/`, `skills.json`, `.lock`), while all Grow host and tool artifacts reside under `$GROW_HOME/state/session-files/<session_id>/`.

#### Scenario: Deleting a session removes both engine volume and host session files
- **WHEN** a quiescent session is deleted via Grow
- **THEN** the engine removes `$GROW_HOME/state/sessions/<session_id>/` under lock and Grow removes `$GROW_HOME/state/session-files/<session_id>/`, leaving no stale sidecars behind.

#### Scenario: Redundant active_sessions registry is absent
- **WHEN** Grow sessions open, close, or restart after a crash
- **THEN** Grow does not create or read `active_sessions.json` or `active_sessions.lock`, relying on the session engine's exclusive per-session lock (`409 session-already-open`) to prevent dual writers.
