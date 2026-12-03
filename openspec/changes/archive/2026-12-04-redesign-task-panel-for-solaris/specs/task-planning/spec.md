# Delta: task-planning

## MODIFIED Requirements

### Requirement: Child TODO projections follow live and replayed Plans
Pager SHALL project each conversation's committed Solaris `TaskBoard` updates (`rev`, `activeHeadline`, 5-state items) strictly into that conversation's own `TodoPane` both during live `RuntimeEvent::TaskBoardUpdated` routing and during `SessionRuntimeSnapshot` hydration (`/resume`, `/rewind`, or resync). Child `TaskBoard` updates SHALL NOT modify the root conversation's `TodoPane` or root status-bar badge. Authoritative full snapshots (including `/rewind` and resync) SHALL reset `TodoPane` items and `task_board_rev` without arming a transient badge flash, while incremental `SubagentUpdated` and live `TaskBoardUpdated` updates SHALL respect monotonic `task_board_rev` ordering so older metadata never overwrites newer live `TaskBoard` state (including empty clears).

#### Scenario: Live child Plan update
- **WHEN** a registered child receives a live `RuntimeEvent::TaskBoardUpdated`
- **THEN** that child's `TodoPane` and `SubagentInfo.task_board_counts` reflect the 5-state entries and statuses while the root `TodoPane` and root top-bar badge remain unchanged.

#### Scenario: Deferred child Plan replay
- **WHEN** a session with subagents that have committed `TaskBoard` items is resumed or hydrated from `SessionRuntimeSnapshot`
- **THEN** each `SubagentEntry` carries its persisted `task_board_rev` and `todos`, immediately populating both the subagent's `TasksPane` progress badge and the child view's `TodoPane` without arming spurious badge flashes.

#### Scenario: Live Plan precedes deferred replay
- **WHEN** a child view receives a live `TaskBoardUpdated` at `rev = 5` (including an empty board clearing all TODOs) and subsequently receives an incremental `SubagentUpdated` with `task_board_rev <= 5` or `None`
- **THEN** the live `rev = 5` `TodoPane` state is preserved untouched.

#### Scenario: Same-session reconnect replays persisted child Plan
- **WHEN** the session reconnects or executes `/rewind` (reducing `TaskBoard.rev`) and delivers an authoritative `SessionRuntimeSnapshot`
- **THEN** both root and child `TodoPane` projections converge to the authoritative snapshot's `todos` and `task_board_rev` without arming spurious badge flashes, while subsequent live `TaskBoardUpdated` events at higher revisions continue updating normally.

#### Scenario: An already opened child changes its Plan while the parent is detached
- **WHEN** an already-opened child changes its `TaskBoard` while detached or during watch-stream broadcast lag and the runtime delivers a newer authoritative `SessionRuntimeSnapshot`
- **THEN** the child `TodoPane` and `SubagentInfo.task_board_counts` refresh directly from the snapshot without requiring live event replay.

### Requirement: Subagent lifecycle retention and read-only tree task visibility
Grow SHALL respect per-profile retention policies (closing completed read-only `Ephemeral` subagents so child slots are not exhausted), expose explicit `steer_conversation_for` control without mutating session `foreground`, project Solaris's 5-state `TaskBoard` (`pending`, `in_progress`, `blocked`, `done`, `skipped`) strictly per conversation without flatly dumping child rows into root `TodoPane`, and render the `parent_id`-nested conversation tree with semantic titles, live `activeHeadline`, and compact per-child `TaskBoard` progress badges (`done/total` or `done/total !blocked`) in `TasksPane`.

#### Scenario: Read-only subagents auto-close and subagent tasks appear in tree projection
- **WHEN** an `explore` (`Ephemeral`) subagent completes and a coding subagent updates its `TaskBoard` with 5 tasks (2 done, 1 in progress, 1 blocked, 1 pending) while root has 2 own tasks
- **THEN** the `explore` subagent closes cleanly without leaking an active child slot, root `TodoPane` and its top-bar badge show only root's 2 tasks (no flat `└ [Coder]` dump), the child's own `TodoPane` renders all 5 tasks including the distinctly styled `blocked` item, and `TasksPane` displays the child's semantic title, live `activeHeadline` (not clobbered by generic streaming status), and compact progress badge (`2/5 !1`) while `steer_conversation_for` remains available by `conversation_id`.

#### Scenario: Nested subagents render in cycle-safe parent_id tree order in TasksPane
- **WHEN** a child conversation spawns a grandchild conversation (`parent_id == Some(child_id)`) — including when `show_done == false` and a persistent parent is `idle` while its grandchild is still running, or when parent pointers form a cycle
- **THEN** `TasksPane` renders the grandchild indented beneath its parent with tree connectors (without dropping cyclic nodes or scrambling order via global sorting), preserves visual→physical index alignment when filtered (`f`), progressively elides lower-priority right badges on narrow widths without overwriting the left status icon, and opens the selected child's hydrated `TodoPane` on `Enter`.

#### Scenario: Blocked tasks remain active and visually distinct across full TUI, /tasks, and minimal mode
- **WHEN** a conversation's `TaskBoard` contains completed items plus a `blocked` item (including past row 8 in minimal mode)
- **THEN** `TodoPane` renders the `blocked` item with `blocked_mark()` in error styling and retains it when `show_done` is toggled off, `/tasks` renders the `blocked` item with `blocked_mark()`, top-bar badges (`Default`, `Colon`, `Comma`) include the blocked count, and `pager-minimal` keeps the todo panel visible and prioritizes blocked/in-progress rows on overflow.
