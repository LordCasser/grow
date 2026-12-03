# Change: Modernize Grow v3 Slash Commands and Remove Legacy Memory Subsystem

## Why

Grow v3 (Solaris Core) migrated execution to `RuntimeController`, leaving the Pager slash command surface in a split state:
1. **Broken v3 capabilities**: `Effect::RefreshAvailableCommands` and `runtime_handler.rs` never sync `available_tools`, `available_commands`, or `behavior_availability`, leaving `/loop`, `/behavior goal`, and dynamic `/<skill>` / `/<workflow>` commands permanently hidden or broken; `Effect::ExecuteSlashCommand` silently swallows unknown commands via `_ => None`, breaking `/workflow` run control and `/goal` operations; `/trajectory` discards `session_id`; `disable_plugins` blocks `/skills` and `/mcps` inconsistently.
2. **Unused legacy memory mechanisms**: Cross-session Markdown/vector memory (`/memory`, `/remember`, `/flush`, `/dream`, `grow memory`, `crates/codegen/memory`, memory tools/prompts/sidebands) is not needed in Grow v3 and adds substantial surface area, broken `/memory` prompt injection, and dead config paths.
3. **Legacy v2 bloat & overlapping commands**: Dead `/release-notes`, `/share`, `/announcements`, SuperGrok `restricted` paywall code, stale `Build` docs, `/agents` vs `/dashboard` drift, and redundant top-level commands (`/ask`, `/always-approve`, `/auto`, `/normal`, `/clarify`, `/workflows`, `/workflow-run`, `/history`, `/context`, `/session-info`, `/hooks`, `/skills`, `/mcps`, `/compact-mode`, `/timestamps`, `/vim-mode`, `/shortcuts`, `/view-plan`) clutter the slash menu.

## What Changes

- **P0 — Solaris v3 Runtime Command Rewiring**:
  - Sync live `available_tools`, `behavior_availability` (`Normal`, `Clarify`, `Plan`, `Workflow`, `Goal`), and dynamic `/<skill>` / `/<workflow>` `AvailableCommand` entries from `RuntimeController` into Pager sessions on open/load/resync and skill reloads.
  - Expose direct `RuntimeController::execute_workflow_slash_for`, `execute_goal_slash_for`, and `list_workflows_for`, and wire `Effect::ExecuteSlashCommand` to execute `/goal` and `/workflow` control operations with explicit errors instead of silent `_ => None` fallthrough.
  - Fix `Effect::LaunchTrajectory` to call `start_trajectory_viewer_for(Some(session_id))`.
  - Decouple MCP and Skills access from deprecated `disable_plugins` gating.
- **Memory Subsystem Removal**:
  - Remove the `crates/codegen/memory` crate from the workspace and remove memory tools, sideband flush/dream/remember, CLI `memory` subcommand & `--experimental-memory`/`--no-memory` flags, `/remember`, `PromptInputMode::Remember`, `MemoryModal`, `SessionEvent::MemorySaved`, `MemorySearchToolCallBlock`, memory prompt sections, config types, diagnostics loggers, and user-guide memory docs.
- **P1 — Dead Code Cleanup, Naming Alignment & Docs Rewrite**:
  - Remove `/release-notes` (`Effect::FetchChangelog`), `/share`, `/announcements`, SuperGrok `restricted` gating, `/recap` legacy ACP hidden default, and ghost catalog entries (`vim`, `chat`, `cloud`).
  - Rename `/agents` to `/dashboard` to eliminate collision with `/agent` and `/config-agents`.
  - Update `docs.rs` (`GROW_DOCS_URL`) and rewrite `docs/user-guide/04-slash-commands.md` to match the real v3 command catalog.
- **P2 — Full Command Catalog Convergence**:
  - Merge `/ask`, `/always-approve`, `/auto` → `/permission [ask|auto|always-approve]`.
  - Merge `/normal`, `/clarify` → `/behavior [normal|clarify|plan|workflow|goal]`.
  - Add first-class `/goal` builtin (`set|edit|budget|pause|resume|status|clear`).
  - Unify `/workflow`, `/workflows`, `/workflow-run` into `/workflow [open|list|run <name> [args]|pause|resume|stop [<run>]|<prompt>]`.
  - Merge `/history` → `/resume [query|--prompts]`.
  - Merge `/context`, `/session-info` → `/usage [context|info]`.
  - Merge `/hooks`, `/skills`, `/mcps` → `/extensions [mcps|skills|hooks]`.
  - Merge `/view-plan` → `/plan [view|<description>]`.
  - Merge `/shortcuts` → `/help [shortcuts]`.
  - Consolidate `/compact-mode`, `/timestamps`, `/vim-mode` into `/settings` (retaining `/multiline`).
