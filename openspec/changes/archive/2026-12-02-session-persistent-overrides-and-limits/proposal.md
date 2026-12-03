# Proposal: Session-Persistent Tool Overrides and Runtime Limits

## Why
Currently, session-scoped MCP server and tool overrides in Grow write only to Solaris `OverrideScope::Memory`, so toggles disappear whenever a session is closed and resumed (`--resume`). Core built-in tools lack a session-level enable/disable API, and Solaris v0.11.0's durable runtime `Session::update_limits` hard ceilings are not exposed to users. Meanwhile, stale comments referencing `skills.json` / `refresh_open_session_skills` remain in `grow-runtime` even though Solaris v0.11.0's pure in-memory `AgentServerOptions.skills` / `UpdateSurfacePatch::with_skills` already achieves zero disk writes (making `SkillLoader` unnecessary).

## What Changes
- **Persistent `OverrideScope::Session` for MCP & Core Tools**: Upgrade session-scoped MCP server (`mcp:<server>`), MCP tool, and core built-in tool toggles to Solaris branch-scoped `OverrideScope::Session` (journal-persisted, surviving `--resume`, `/fork`, and `/rewind`, without mutating `config.toml`), rehydrating `SessionOverlay` and `McpPool` connections on session reopen and rewind.
- **Session-Level Core Built-In Tool Overrides**: Add `RuntimeController::set_tool_override_for` and `session_overrides_for` backed by `SessionOverridesPatch::with_tool(..., OverrideScope::Session)`.
- **Runtime Session Hard Limits (`/limits`)**: Expose `SessionLimitsPatch`, `RuntimeController::update_session_limits_for`, `session_limits_for`, and a `/limits` slash command in Pager wrapping Solaris `Session::update_limits` (durable `>= 1` ceilings, explicitly decoupled from resettable soft Goal budgets).
- **Documentation & Stale Comment Cleanup**: Remove stale `skills.json` / `v0.8.0` / `refresh_open_session_skills` comments and explicitly document keeping pure in-memory skills (no `SkillLoader`).

## Impact
- `crates/grow-runtime/src/{live_config.rs, controller.rs, storage.rs, types.rs, events.rs, tools.rs}`
- `crates/codegen/pager/src/{slash/commands/limits.rs, slash/commands/mod.rs, app/actions.rs, app/root/dispatch/{router.rs, task_result.rs}, app/root/effects/mod.rs}`
- `docs/architecture/README.md`, `crates/grow-runtime/README.md`, `crates/codegen/pager/docs/user-guide/04-slash-commands.md`
