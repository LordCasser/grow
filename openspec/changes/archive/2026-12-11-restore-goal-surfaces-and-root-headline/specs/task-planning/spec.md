## MODIFIED Requirements

### Requirement: Child TODO projections follow live and replayed Plans
Pager SHALL project each conversation's committed Solaris `TaskBoard` updates (`rev`, `activeHeadline`, 5-state items) strictly into that conversation's own `TodoPane` both during live `RuntimeEvent::TaskBoardUpdated` routing and during `SessionRuntimeSnapshot` hydration (`/resume`, `/rewind`, or resync). Child `TaskBoard` updates SHALL NOT modify the root conversation's `TodoPane` or root status-bar badge. Authoritative full snapshots (including `/rewind` and resync) SHALL reset `TodoPane` items, `active_headline`, and `task_board_rev` without arming a transient badge flash, while incremental `SubagentUpdated` and live `TaskBoardUpdated` updates SHALL respect monotonic `task_board_rev` ordering so older metadata never overwrites newer live `TaskBoard` state (including empty clears). When a conversation's `TodoPane` carries a non-empty `active_headline`, `TodoPane`, `pager-minimal`'s inline todo panel, and `/dashboard`'s top-level working session row (while waiting on model output) SHALL surface that headline without altering panel height or rendering when `active_headline` is absent.

#### Scenario: Root TaskBoard activeHeadline surfaces across TodoPane, minimal panel, and Dashboard
- **WHEN** the root conversation receives a `SessionRuntimeSnapshot` or live `RuntimeEvent::TaskBoardUpdated` containing a non-empty `active_headline`
- **THEN** root `TodoPane` renders the headline header row above its items, `pager-minimal`'s inline todo panel displays the headline with matching reserved panel height, and `/dashboard`'s working top-level row displays the headline instead of generic `"Thinking…"` while waiting on the model.

#### Scenario: Live child Plan update
- **WHEN** a registered child receives a live `RuntimeEvent::TaskBoardUpdated`
- **THEN** that child's `TodoPane` (including its `active_headline`) and `SubagentInfo.task_board_counts` reflect the 5-state entries and statuses while the root `TodoPane` and root top-bar badge remain unchanged.

#### Scenario: Deferred child Plan replay
- **WHEN** a session with subagents that have committed `TaskBoard` items is resumed or hydrated from `SessionRuntimeSnapshot`
- **THEN** each `SubagentEntry` carries its persisted `task_board_rev`, `active_headline`, and `todos`, immediately populating both the subagent's `TasksPane` progress badge and the child view's `TodoPane` without arming spurious badge flashes.

#### Scenario: Live Plan precedes deferred replay
- **WHEN** a child view receives a live `TaskBoardUpdated` at `rev = 5` (including an empty board clearing all TODOs) and subsequently receives an incremental `SubagentUpdated` with `task_board_rev <= 5` or `None`
- **THEN** the live `rev = 5` `TodoPane` items and `active_headline` state are preserved untouched.

#### Scenario: Same-session reconnect replays persisted child Plan
- **WHEN** the session reconnects or executes `/rewind` (reducing `TaskBoard.rev`) and delivers an authoritative `SessionRuntimeSnapshot`
- **THEN** both root and child `TodoPane` projections converge to the authoritative snapshot's `todos`, `active_headline`, and `task_board_rev` without arming spurious badge flashes, while subsequent live `TaskBoardUpdated` events at higher revisions continue updating normally.

#### Scenario: An already opened child changes its Plan while the parent is detached
- **WHEN** an already-opened child changes its `TaskBoard` while detached or during watch-stream broadcast lag and the runtime delivers a newer authoritative `SessionRuntimeSnapshot`
- **THEN** the child `TodoPane` and `SubagentInfo.task_board_counts` refresh directly from the snapshot without requiring live event replay.
