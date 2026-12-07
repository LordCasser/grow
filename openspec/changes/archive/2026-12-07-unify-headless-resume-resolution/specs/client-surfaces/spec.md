## ADDED Requirements

### Requirement: CLI session resume resolution enforces directory scoping across TUI and headless
CLI startup session resolution (`--resume`/`-r`, `--continue`/`-c`, `--session-id`/`-s`, `--fork-session`, `--worktree`/`-w`, and `--cwd`) SHALL share one canonical flag-intent and materialization pipeline across interactive TUI and headless (`-p`) modes, honoring pre-sandbox pinning (`resume_title_pinned`) so post-sandbox materialization does not re-run title selection. Explicit session IDs SHALL resolve across directories and open in the session's persisted working directory (`meta.cwd`) without relocating the session to the caller's `--cwd`. Non-ID title lookups (`--resume <title>`), bare `--resume`, and `-c`/`--continue` SHALL scope strictly to the canonicalized effective launch directory and SHALL fail closed without falling back to sessions from other directories or worktrees. Non-ID title lookups SHALL use trimmed case-insensitive matching with sole-manual-rename tie-breaking, fail closed on remaining ambiguity with candidate IDs, never match UUID-shaped arguments against titles, and report `title_miss_hint` when unmatched (including with `--worktree`). `PagerArgs::apply_cwd` SHALL normalize `args.cwd` to its canonical path after changing the working directory so relative `--cwd` paths do not double-resolve downstream.

#### Scenario: Headless title resume misses when title exists only in another worktree
- **WHEN** session A with title `"worker-a"` exists in worktree A, no session with that title exists in worktree B, and headless mode is invoked in worktree B (or with `--cwd` pointing to B) with `--resume "worker-a"`
- **THEN** resolution fails closed before opening any session or issuing any model request, emits a structured error when using JSON/streaming output formats, and leaves session A untouched.

#### Scenario: Headless bare resume and continue stay within the current worktree
- **WHEN** sessions exist in worktree A, worktree B has no sessions, and headless mode is invoked in worktree B with bare `--resume` or `-c`/`--continue`
- **THEN** resolution fails closed with a current-directory no-session error and does not resume session A or issue any model request.

#### Scenario: Explicit session ID resumes cross-directory in its persisted working directory
- **WHEN** headless or TUI mode is invoked in worktree B (with or without `--cwd B`) with `--resume <session-id-of-A>`
- **THEN** resolution locates session A by exact ID, opens it in A's persisted `meta.cwd` (never relocating A to B), and emits A's actual `cwd` in headless `system/init` metadata.

#### Scenario: Title matching honors current-directory isolation, manual-rename tie-break, ambiguity, and UUID guard
- **WHEN** a session with title `"Shared Task"` exists in both worktree A and worktree B, or two sessions in worktree B share a title, or a non-existent UUID matches a session's title
- **THEN** invoking `--resume "shared task"` in B selects B's session (not A's), a sole manually renamed session in B wins over auto-titled duplicates while remaining duplicates fail closed listing candidate IDs, and a UUID-shaped argument never matches by title.

#### Scenario: Invalid startup flag combinations and missing worktree resume targets fail closed in headless
- **WHEN** headless mode receives `-s` with `-r`/`-c` without `--fork-session`, `--fork-session` without `-r`/`-c`, `--fork-session` combined with `--worktree`, a non-UUID or already-used `-s`, or `--worktree --resume <missing>`
- **THEN** startup fails closed before starting a runtime controller or creating a worktree, emitting the error through the active headless output format.

#### Scenario: Relative `--cwd` is normalized after changing working directory
- **WHEN** Grow is invoked with a relative `--cwd` path (such as `--cwd ./worktree-b`)
- **THEN** `PagerArgs::apply_cwd` canonicalizes `args.cwd` after switching into it so subsequent config, sandbox, title lookup, and headless session execution all resolve against the same canonical directory.
