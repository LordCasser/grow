# Design: Session-Persistent Tool Overrides and Runtime Limits

## 1. Persistent `OverrideScope::Session` & `McpPool` Rehydration
- Keep `OverrideScopeKind` with two clear scopes (`SessionMemory` retained as the session-scoped identifier or renamed cleanly; keep `OverrideScopeKind::SessionMemory` vs `OverrideScopeKind::GlobalDisk`? First-principles cleanup: rename to `OverrideScopeKind::Session` and `OverrideScopeKind::GlobalDisk`? Wait — check callers: `e2e_solaris_runtime.rs` is untracked, keeping `OverrideScopeKind::Session` in `live_config.rs` + updating `controller.rs` and `pager` is super clean and removes misleading "Memory" wording since MCP/tool overrides now persist in the session journal!).
- **Write path**:
  - `set_mcp_server_enabled_for(..., OverrideScopeKind::Session)` / `set_mcp_tool_enabled_for(..., OverrideScopeKind::Session)`:
    1. Updates `state.overlay`.
    2. Applies `SessionOverridesPatch` via Solaris `OverrideScope::Session` (journal-persisted, branch-scoped) AND clears any shadowed key in `OverrideScope::Memory` (`ToolOverrideState::Inherit`).
    3. Re-runs `sync_mcp_servers_background` + `reconcile_mcp_servers_into_active`.
  - `reset_mcp_server_override_for` / `reset_mcp_tool_override_for` / `GlobalDisk` commit / `delete_mcp_server`:
    - Clears BOTH `OverrideScope::Session` and `OverrideScope::Memory` via `ToolOverrideState::Inherit` so provenance cleanly returns to `Disk`.
  - Skills and Hooks remain in `SessionOverlay` for session scope (Solaris `session:overrides` models tool groups and tools, not host hooks/skills).
- **Rehydration path (`open_or_create_volume`, `fork_session`, `rewind_for`)**:
  - Add `SessionOverlay::rehydrate_from_solaris_overrides(&mut self, layer: &OverridesLayer, disk_mcp: &IndexMap<String, McpServerConfig>)`:
    - Maps each disk MCP server's `mcp_tool_group_id(server_name)` against `layer.tool_groups` into `overlay.mcp_servers`.
    - Maps `layer.tools` entries: known MCP qualified tool names into `overlay.mcp_tools`, and all other non-MCP tool names into `overlay.core_tools: BTreeMap<String, TriStateOverride>`.
  - Call `rehydrate_from_solaris_overrides` in `open_or_create_volume` BEFORE inserting `state` into `pool` and calling `self.sync_mcp_servers_background(&cwd_for_bg)`. Because `sync_mcp_servers_background` computes the union of `overlay.project_mcp_configs(&cfg.mcp_servers)` across open sessions, any session-enabled MCP server that is `enabled = false` in `config.toml` automatically connects on reopen!
  - On `rewind_for`, re-read `state.session.overrides()?.session`, replace MCP/core entries in `state.overlay`, and call `self.sync_mcp_servers_background(&cwd)` so branch-scoped overrides stay 100% synchronized after `/rewind`.
  - On `/fork`, Solaris automatically preserves branch-scoped `OverrideScope::Session` in the forked journal; `fork_session` only needs to clone host-only `skills`/`hooks` from parent overlay and rehydrate MCP/core overrides from the forked session.

## 2. Core Built-In Tool Session Overrides
- Add `RuntimeController::set_tool_override_for(session_id, tool_name, state: TriStateOverride) -> Result<SessionOverridesView>`:
  - Calls `state.session.set_overrides(SessionOverridesPatch::new().with_tool(tool_name, state.to_solaris()), OverrideScope::Session)` (Solaris validates non-empty, valid syntax, and rejects `RESERVED_TOOL_NAMES` with `400 invalid-override`).
  - Mirrors `tool_name -> state` in `state.overlay.core_tools`.
- Add `RuntimeController::session_overrides_for(session_id) -> Result<SessionOverridesView>` returning `state.session.overrides()`.

## 3. Runtime Session Hard Limits (`Session::update_limits`) & `/limits`
- Add `SessionLimitsPatch` in `crates/grow-runtime/src/types.rs` with the 8 Solaris v0.11.0 fields (`max_session_tokens`, `max_turn_steps`, `max_turn_model_calls`, `max_turn_tool_calls`, `turn_duration_ms`, `max_queued_inputs`, `stream_idle_timeout_ms`, `tool_execution_timeout_ms`), all `Option<u64>`, validated `>= 1` before calling `Session::update_limits`.
- Mirror the returned `BTreeMap<String, u64>` inside `GrowSessionMeta.limit_overrides` (persisted via `session:meta.metadata`) so `RuntimeController::session_limits_for` reads active hard limits without performing a mutating `update_limits({})` write.
- Explicitly decouple from Goal soft budgets: `Session::update_limits` accepts only positive integers (`>= 1`) and cannot unset keys via `null`; Goal's resettable soft budgets continue to live in `GoalState`.
- Add `/limits` command in Pager:
  - `/limits` — inspect active session hard limits (and note positive-integer durability semantics).
  - `/limits <key>=<value> [...]` (accepts canonical snake_case or camelCase keys like `max_turn_steps=40`, `max_session_tokens=200000`, `turn_duration_ms=300000`) — calls `RuntimeController::update_session_limits_for` and prints the updated limits table in scrollback.

## 4. Zero-Disk Pure In-Memory Skills (No `SkillLoader`)
- Clean stale `skills.json` / `v0.8.0` / `refresh_open_session_skills` comments in `grow-runtime` to document Solaris v0.11.0 pure in-memory `AgentServerOptions.skills` / `UpdateSurfacePatch::with_skills`. Explicitly do NOT adopt `SkillLoader`.
