## ADDED Requirements

### Requirement: Pager synchronizes Solaris v3 tools, behaviors, and dynamic slash commands from RuntimeController
Pager SHALL synchronize active session tool capabilities, supported Behaviors (`Normal`, `Clarify`, `Plan`, `Workflow`, `Goal`), and enabled user-invocable Skills and Workflows directly from `RuntimeController` into session state and slash completion catalogs whenever a session opens, loads, resyncs, or reloads skills.

#### Scenario: Scheduler-gated and behavior-gated commands unlock on Solaris v3 session open
- **WHEN** a Grow v3 session opens or loads with `scheduler_create` active and Solaris v3 behaviors enabled
- **THEN** `session.available_tools` contains the active tool set so `/loop` is visible and executable, and `behavior_availability` advertises `Goal` and `Workflow` so `/behavior goal`, `/goal`, and `/workflow` succeed.

#### Scenario: User-invocable skills and workflows appear in slash completion
- **WHEN** `Effect::RefreshAvailableCommands` runs or `RuntimeEvent::SkillsUpdated` arrives for a session with enabled user-invocable skills or discovered workflows
- **THEN** those skills and workflows are projected into `session.available_commands` with `skill` or `workflow` provenance metadata so users can complete and invoke `/<skill>` and `/<workflow>` from the prompt.

### Requirement: Host slash commands dispatch directly to RuntimeController without silent fallthrough
`Effect::ExecuteSlashCommand` SHALL strip leading `/` prefixes, route `/goal` and `/workflow` runtime management commands to `RuntimeController`, emit a command receipt on success, and return an explicit method-not-found error for unrecognized host commands rather than silently succeeding.

#### Scenario: Goal and workflow host commands execute against the addressed session
- **WHEN** a user invokes `/goal set <objective>`, `/goal pause`, `/workflow run <name> [args]`, or `/workflow stop <run>` (including via overlay or dashboard controls)
- **THEN** `Effect::ExecuteSlashCommand` routes the command to the targeted `session_id` on `RuntimeController` and projects the resulting state change or explicit rejection notice.

#### Scenario: Unrecognized host slash command fails explicitly
- **WHEN** `Effect::ExecuteSlashCommand` receives an unsupported command name
- **THEN** it returns an explicit `MethodNotFound` error rather than silently returning success.

### Requirement: Trajectory viewer launch binds strictly to the addressed session
`Effect::LaunchTrajectory` SHALL launch the trajectory viewer for the explicit `session_id` carried by the effect rather than falling back to the globally focused session.

#### Scenario: Launching trajectory from a non-focused or multi-session view
- **WHEN** a user triggers `/trajectory` or `Ctrl+X T` on a session
- **THEN** `RuntimeController::start_trajectory_viewer_for(Some(session_id))` is invoked with that exact session identifier.

### Requirement: Converged Grow v3 slash command catalog eliminates v2 leftovers and duplicate entry points
The Pager builtin slash command catalog SHALL remove retired v2 commands and memory entry points (`/release-notes`, `/remember`, `/memory`, `/flush`, `/dream`, `/share`, `/announcements`) and converge overlapping entry points into orthogonal namespaces: `/permission`, `/behavior`, `/plan [view|<prompt>]`, `/goal`, `/workflow`, `/resume [query|--prompts]`, `/usage [context|info]`, `/extensions [mcps|skills|hooks]`, `/help [shortcuts]`, `/dashboard` (renamed from `/agents`), and `/settings` (absorbing `/compact-mode`, `/timestamps`, `/vim-mode`).

#### Scenario: Converged commands route sub-arguments to their unified targets
- **WHEN** a user invokes `/usage context`, `/usage info`, `/plan view`, `/help shortcuts`, `/extensions mcps`, `/extensions skills`, `/extensions hooks`, `/resume --prompts`, `/resume <query>`, or `/workflow open`
- **THEN** each command dispatches the corresponding modal tab, preview, search, or workspace action with argument completion, while retired duplicate top-level commands (`/ask`, `/always-approve`, `/auto`, `/normal`, `/clarify`, `/workflows`, `/workflow-run`, `/history`, `/context`, `/session-info`, `/mcps`, `/skills`, `/hooks`, `/compact-mode`, `/timestamps`, `/vim-mode`, `/shortcuts`, `/view-plan`, `/agents`, `/release-notes`, `/remember`) are no longer registered.

#### Scenario: Extensions modal stays accessible independently of legacy plugin flags
- **WHEN** a user invokes `/extensions` (including `mcps` or `skills`)
- **THEN** the Extensions modal opens without being silently swallowed by legacy `disable_plugins` gating.

### Requirement: Cross-session memory subsystem is removed from Grow v3
Grow v3 SHALL NOT expose cross-session memory storage, tools, CLI subcommands/flags, prompt remember mode, or memory slash/UI entry points.

#### Scenario: No memory CLI, runtime tool, or TUI entry point exists
- **WHEN** Grow starts via CLI or TUI
- **THEN** `grow memory`, `--experimental-memory`, `--no-memory`, `/remember`, `/memory`, `/flush`, `/dream`, `# ` remember prompt mode, and `memory_search` / `memory_get` / `memory_write` tools are absent.
