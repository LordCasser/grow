## ADDED Requirements

### Requirement: Direct in-process runtime binding replaces ACP, Leader, and Marketplace surfaces

`cli`, `pager`, and `pager-minimal` (`crates/codegen/cli/src/main.rs`, `crates/codegen/pager/src/app/mod.rs`) SHALL communicate with `grow-runtime` directly in-process via typed Rust commands, snapshots, `WatchStream`, and `InteractionSubscription`, removing `acp-transport`, `leader` daemon commands, and `/plugins` or `/marketplace` UI surfaces while preserving Fullscreen and Minimal TUI modes, local `/dashboard`, `Ctrl+X` session controls, and `grow -p` headless execution.

#### Scenario: TUI streams deltas, tool progress, and approvals without ACP serialization

- **WHEN** the user submits a prompt in Fullscreen or Minimal TUI mode
- **THEN** `pager` dispatches a typed command to `grow-runtime`, renders streaming text/reasoning deltas and `tool_progress` updates from `WatchStream`, and presents `ask_user` or `tool_approval` modals directly from `InteractionSubscription`.

#### Scenario: Slow TUI observer recovers via fresh snapshot

- **WHEN** `WatchStream` terminates with `503 slow-observer` during high-volume output
- **THEN** `grow-runtime` reconnects `Session::watch` to obtain an authoritative `snapshot` frame and reconciles `pager` state without freezing the active turn or losing committed messages.

#### Scenario: Host-owned prompt draft queue supports zero-IO edit, reorder, and steer promotion

- **WHEN** the user submits additional prompts while a turn is active and edits, reorders, deletes, or promotes a queued row in `QueuePane`
- **THEN** `grow-runtime` mutates the unsubmitted host draft queue in memory without writing intermediate edits to `journal.jsonl`, promotes selected rows via `Session::directive("steer", ...)`, and submits the head draft automatically when the active turn returns to `Idle`.

### Requirement: Welcome screen shortcuts act immediately without silent confirmation traps

The Welcome home surface (`crates/codegen/pager/src/views/welcome/`, `crates/codegen/pager/src/app/root/mod.rs`) SHALL present the Grow 3.0.0 Solaris Core identity (refreshed 3.0 Braille character emblem, `v3.0.0` hero badge, active model summary, and v3.0 tips without legacy `/feedback` prompt copy) and keep every advertised home shortcut immediately responsive:
- When `ActiveView::Welcome` is showing the home screen without an open session picker, worktree dialog, exit suspension, or busy running session turn, pressing the advertised Quit shortcut (`Ctrl+Q` outside VS Code-family terminals, `Ctrl+D` everywhere) SHALL initiate clean exit suspension on the first press, matching clicking or pressing `Enter` on the `Quit` menu item.
- Pressing `Ctrl+N` on the Welcome home screen SHALL start a new session on the first press without requiring double-press confirmation.
- Whenever a `PendingAction` confirmation is armed on the Welcome screen (for example when a background session turn is still running behind `/home`), the Welcome screen SHALL visibly render `<key>: press again to <action>` in its status/tip slot so no armed confirmation is ever silent.

#### Scenario: First Ctrl+Q press exits cleanly from Welcome home

- **WHEN** Grow is on the Welcome home screen with no active session turn (including after a startup session-creation failure) and the user presses `Ctrl+Q` once
- **THEN** `AppView::handle_input` returns `InputOutcome::Action(Action::Quit)` immediately without arming a silent confirmation, and the runtime cleanly suspends and exits.

#### Scenario: Busy session behind Welcome still guards quit with visible confirmation

- **WHEN** a resident session has an active running turn behind `/home` and the user presses `Ctrl+Q` once on the Welcome home screen
- **THEN** the first press arms `PendingAction` for `Action::Quit`, the Welcome screen visibly renders the `press again to quit` hint, and the second press within the confirmation window enters exit suspension.

#### Scenario: First Ctrl+N press starts a session from Welcome home

- **WHEN** Grow is on the Welcome home screen and the user presses `Ctrl+N` once
- **THEN** `AppView::handle_input` returns `InputOutcome::Action(Action::NewSession)` immediately without requiring a second press.

#### Scenario: Session readiness clears the starting-session spinner immediately

- **WHEN** `grow-runtime` completes `CreateSession`, `WorktreeSessionCreated`, or `LoadSession` and binds the session in `pager`
- **THEN** `pager` clears `mcp_init_progress` immediately rather than leaving `Starting session…` spinning until the 30-second orphan seed expiry.
