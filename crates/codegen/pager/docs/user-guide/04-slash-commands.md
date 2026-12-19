# Slash Commands

Type `/` at the start of the prompt to open the command menu, fuzzy-search built-ins and skills, or see argument suggestions. Each row displays the command name on the left and its subtle category or source (`session`, `config`, `inspect`, `action`, `skill`) on the right.

## Session

### `/new`
Start a fresh session in the current working directory.

### `/resume [query | --prompts]`
Open the session picker to resume a previous conversation, or pass a query to search historical conversation content immediately. Use `/resume --prompts` to fuzzy-search and recall previous input prompts.

### `/fork [directive]`
Fork the current session into a new session branch (optionally creating a git worktree).

### `/delete`
Delete the current session and return to the home screen.

### `/rename [title]`
Rename the current session title.

### `/home`
Return to the welcome screen without quitting Grow.

### `/quit`
Exit Grow cleanly.

### `/cd <path>`
Change the working directory for the current session.

### `/rewind`
Rewind the conversation timeline to an earlier prompt (leaving workspace files on disk untouched).

### `/compact [focus]`
Compact the current conversation context to free token budget, with an optional focus instruction.

## Config

### `/model [model-id [effort]]`
Switch the active model (and optional reasoning effort). Run bare `/model` to open the searchable model picker (`Ctrl+X` then `m`).

### `/effort [none|minimal|low|medium|high|xhigh|max]`
Adjust the reasoning effort level for models that support configurable reasoning.

### `/agent [name]`
Switch the active session agent definition (`Ctrl+X` then `a`).

### `/permission [ask | auto | always-approve]`
Choose the session permission policy (`Ctrl+X` then `p`). Run bare `/permission` to open the selector.

### `/behavior [normal | orchestrator | plan | goal]`
Choose how the primary agent collaborates (`Ctrl+X` then `b`):
- `normal`: direct execution
- `orchestrator`: built-in coordinator (locks `/agent` switching) that delegates work to subagents and lands isolated worktrees
- `plan`: draft a complete plan and wait for approval before executing
- `goal`: pursue a long-term objective across idle continuations

### `/plan [view | <description>]`
Enter Plan mode, open the current saved plan preview (`/plan view`), or switch to Plan mode and immediately start planning `<description>`.

### `/extensions [mcps | skills | hooks]`
Open Extensions to inspect and toggle MCP servers, discovered skills, or lifecycle hooks. Session-scoped MCP toggles persist in the session journal across `--resume`, `/fork`, and `/rewind` without editing `config.toml`.

| Direct command | Equivalent command | Opens |
| --- | --- | --- |
| `/mcps` | `/extensions mcps` | MCP servers and tools |
| `/skills` | `/extensions skills` | Installed skills |
| `/hooks` | `/extensions hooks` | Lifecycle hooks |

In minimal mode, `/mcps` shows a list below the prompt. Use `Esc` to close any of these views.

### `/limits [key=value ...]`
Inspect or update durable positive-integer (`>= 1`) session hard ceilings (`max_session_tokens`, `max_turn_steps`, `max_turn_model_calls`, `max_turn_tool_calls`, `turn_duration_ms`, `max_queued_inputs`, `stream_idle_timeout_ms`, `tool_execution_timeout_ms`), independent of resettable Goal soft budgets.

### `/config-agents`
Open the Agents configuration modal to inspect or edit local agent definitions.

### `/settings`
Open the full interactive Settings modal (`F2` or `Ctrl+,`) to configure theme, compact mode, timestamps, vim scrollback navigation, scroll physics, and other preferences.

### `/theme [name]`
Switch color theme (fullscreen mode only).

### `/multiline`
Toggle multiline prompt editing mode.

### `/edit-prompt`
Edit the current prompt draft in your external `$EDITOR` (minimal mode).

### `/minimal` / `/fullscreen`
Switch between fullscreen TUI mode and minimal inline scrollback mode. Only the opposite mode's command is shown in completion.

### `/toggle-mouse-reporting`
Toggle terminal mouse capture on or off.

## Inspect

### `/help [shortcuts]`
Open the Command Palette (`Ctrl+P`), or run `/help shortcuts` to open the Keyboard Shortcuts cheatsheet.

### `/docs [how-to | web | <title>]`
Browse built-in How-to Guides, jump directly to a guide by title, or run `/docs web` to open online Grow documentation.

### `/tutorial`
Open the interactive getting-started tutorial (fullscreen mode only).

### `/dashboard`
Open the fullscreen Agent Dashboard to monitor, peek, attach to, or dispatch across active sessions.

### `/usage [context]`
Open the Usage modal showing token and cost diagnostics, or jump directly to the context window breakdown (`/usage context`).

### `/info`
Show current session metadata and model info (opens the Session Info tab in fullscreen/inline mode, or prints a summary block in minimal mode).

### `/queue`
Inspect and manage queued prompts waiting to run.

### `/tasks`
Open the Tasks pane showing background processes, subagents, and scheduled loops.

### `/timeline`
Toggle the turn timeline rail along the right edge of the scrollback (fullscreen mode only).

### `/trajectory`
Launch the live local Trajectory debugger bound to the active session.

### `/find [query]`
Search the conversation scrollback (fullscreen mode only).

### `/jump`
Jump directly to any turn or block in the scrollback (fullscreen mode only).

### `/expand`
Expand the last collapsed block (minimal mode).

### `/copy [n] [path]`
Copy the latest (or `n`-th from last) assistant response to the clipboard or save it to a file.

### `/export [path]`
Export the conversation to a Markdown file.

### `/transcript`
Open the full conversation transcript in an external pager.

### `/doctor [fix [id]]`
Run environment diagnostics and inspect or apply automated fixes.

### `/debug [scroll | fps | log | status]`
Toggle developer diagnostic overlays (available in debug builds).

### `/feedback`
Share product feedback or report issues.

## Action

### `/goal [set <objective> | edit <objective> | budget <tokens|none> | pause | resume | status | clear]`
Manage the active session's Goal directly from the prompt:
- `/goal set <objective>` — create a Goal and switch to Goal behavior
- `/goal edit <objective>` — revise the active Goal objective
- `/goal budget <tokens|none>` — update or clear the token budget
- `/goal pause` / `/goal resume` — pause or reactivate automatic continuation
- `/goal status` — print current Goal status
- `/goal clear` — clear the session Goal

### `/loop <interval> <prompt>`
Schedule a recurring prompt task (available whenever the active session exposes `scheduler_create`).

### `/recap`
Generate a concise "where was I" summary of the current session.

### `/btw <question>`
Ask a quick side question without interrupting or mutating the active turn.

## Dynamic Commands (`skill`)

Enabled user-invocable skills from `~/.grow/skills/` and `.grow/skills/` automatically appear in the `/` menu as `/<name>` with `skill` badges.
