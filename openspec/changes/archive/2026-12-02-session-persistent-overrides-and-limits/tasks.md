## Tasks

### 1. Persistent `OverrideScope::Session` & Rehydration (`grow-runtime`, `pager`)
- [x] 1.1 Rename `OverrideScopeKind::SessionMemory` to `OverrideScopeKind::Session` (updating `grow-runtime` and `pager`), add `core_tools` + `rehydrate_from_solaris_overrides` on `SessionOverlay` in `crates/grow-runtime/src/live_config.rs`, and wire `OverrideScope::Session` across MCP server/tool toggles, resets, `GlobalDisk` commits, and `delete_mcp_server` in `controller.rs`.
- [x] 1.2 Rehydrate `SessionOverlay` from `session.overrides()?.session` on `open_or_create_volume` (automatically triggering `McpPool` connection for session-enabled servers that are disabled in `config.toml`), `/fork`, and `/rewind`; add `RuntimeController::set_tool_override_for` and `session_overrides_for` for core built-in tools.

### 2. Runtime Session Limits & `/limits` UX (`grow-runtime`, `pager`)
- [x] 2.1 Add `SessionLimitsPatch` (`types.rs`), `limit_overrides` mirror on `GrowSessionMeta` (`storage.rs`), and `RuntimeController::update_session_limits_for` / `session_limits_for` (`controller.rs`) wrapping Solaris `Session::update_limits` (strictly `>= 1`, decoupled from resettable soft Goal budgets).
- [x] 2.2 Add `/limits` slash command and Action/Effect/TaskResult wiring in `pager` to inspect and update session hard limits.

### 3. Stale Skills Comments Cleanup, Tests, Docs & Archival
- [x] 3.1 Clean stale `v0.8.0` / `refresh_open_session_skills` / `skills.json` comments in `grow-runtime` (confirming pure in-memory skills with zero `SkillLoader`).
- [x] 3.2 Add unit tests covering persistent `OverrideScope::Session` surviving close + reopen, `McpPool` rehydration of disk-disabled servers, core built-in tool overrides, `SessionLimitsPatch` validation & `/limits` parsing; update developer/user docs, run workspace verification, record `verification.md`, validate, and archive.
