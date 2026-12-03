# Design: Async Background MCP, Live Hot-Reload & Three-Layer Session Overlay

## Architecture Overview

```
Disk Files ($GROW_HOME/{config.toml,mcp.json,skills/,agents/,hooks/},
            trusted <cwd>/.grow/{config.toml,skills/,agents/,hooks/},
            <cwd>/.mcp.json, AGENTS.md, .grow/rules/)
        │
        ▼ (ConfigWatcher + ConfigEchoGuard)
┌───────────────────────────────────────────┐
│ Layer 1: DiskConfigSnapshot (Arc, hashed) │
└────────────────────┬──────────────────────┘
                     │  ⊕ (pure projection; reload never wipes overlay)
┌────────────────────▼──────────────────────┐
│ Layer 2: SessionOverlay (in-memory only)  │
│  • MCP groups/tools -> Solaris Memory     │
│  • Skills / Hooks   -> ActiveSessionState │
│  • Cloned on /fork, dropped on restart    │
└────────────────────┬──────────────────────┘
                     │
                     ▼ (ReconcileEngine)
┌───────────────────────────────────────────┐
│ Layer 3: Effective Runtime Surface        │
│  • McpPool (async bg connect + events)    │
│  • AgentServer::update_surface (v0.8.0)   │
│    - tool_groups["mcp:<server>"]          │
│    - providers & profiles                 │
│    - workspace_instructions               │
│    - refresh_open_session_skills: true    │
│  • Session::set_overrides(Memory)         │
│  • RuntimeHooks & LiveToolGateState       │
│  • Broadcast RuntimeEvent -> Pager TUI    │
└───────────────────────────────────────────┘
```

## Key Design Decisions

### 1. Native Solaris v0.8.0 Dynamic Tool Groups (No Proxy Tool)
- Core built-in coding tools remain in static `registered_tools` (`group = "default"`).
- Every configured MCP server maps deterministically to a valid Solaris tool group ID `mcp_tool_group_id(server_name)` satisfying `^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$` (`mcp:<server>` when valid, otherwise `mcp:<sanitized>_<hash8>`).
- Root profile (`grow`) and general subagent profiles enable `ToolPoolConfig::dynamic(vec!["mcp:*".into()])` with `ToolDelivery::Deferred`, allowing Solaris to mount `search_tools` and deliver dynamic MCP tools across turn boundaries as servers connect or change without ever recreating `AgentServer` or losing conversation context.
- Restrictive subagent profiles declaring an explicit non-MCP tool allowlist omit dynamic `tool_pool` (`Static` mode) so their capability ceiling stays intact.
- Disk-level server enablement maps to `ToolGroupUpdate::with_enabled(disk_enabled)` (`DisabledByServer` standby when false). Session-level server/tool overrides map natively to `Session::set_overrides(patch, OverrideScope::Memory)`.
- Disk-level per-tool disables (`[mcp.disabled_tools]`) omit disabled tools from `ToolGroupUpdate.tools` unless explicitly re-enabled by `SessionOverlay.mcp_tools`, ensuring zero writes to Solaris's persisted `OverrideScope::Session`.

### 2. Zero-Blocking Event-Driven `McpPool`
- `open_or_create_volume` does NOT await MCP handshakes. It seeds `AgentServerOptions.tool_groups` from `McpPool::list_servers_now()` and launches `McpPool::sync_configs_background(effective_configs, cwd)` asynchronously.
- `McpPool` assigns a monotonic `generation` per slot update so superseded connect tasks cannot overwrite newer configs or disabled states.
- Each connected `rmcp` client installs `PoolClientHandler` implementing `ClientHandler::on_tool_list_changed`, triggering an asynchronous `list_all_tools()` refresh and emitting `McpPoolEvent::ToolsListChanged` + `McpPoolEvent::ServerUpdated`.
- `McpPool` owns a `CancellationToken` cancelled in `shutdown_all()` alongside `process_scope.kill_all()` so process exit completes immediately even while slow HTTP/stdio handshakes are pending.
- Controller subscribes to `McpPool::subscribe()`, coalesces rapid bursts (~50ms), reconciles affected `tool_groups` via `state.server.update_surface`, and emits `RuntimeEvent::McpInitProgress { connected, total }` & `RuntimeEvent::McpServersUpdated`.

### 3. Three-Layer Config Authority & Write Semantics
- **Session-only mutation (`OverrideScopeKind::SessionMemory`)**:
  - Never writes to disk.
  - Updates `SessionOverlay` on `ActiveSessionState` (and `Session::set_overrides(..., OverrideScope::Memory)` for MCP servers/tools).
  - Reconciles `McpPool` demand (disconnects a server when disabled in this session; connects on demand when overriding a disk-disabled server to enabled), `AgentServer::update_surface` (for Skills via `refresh_open_session_skills: true`), and `RuntimeHooks` session overlay.
- **Global disk mutation (`OverrideScopeKind::GlobalDisk`)**:
  - Registers the exact written bytes hash in `ConfigEchoGuard` before writing atomically to the owning TOML / trust file.
  - Clears the matching key from `SessionOverlay` (and resets Solaris `OverrideScope::Memory` to `ToolOverrideState::Inherit`) so the item returns to `EffectiveProvenance::Disk` without shadow confusion.
  - Reloads `DiskConfigSnapshot` and runs `ReconcileEngine`.
- **Reset override (`TriStateOverride::Inherit`)**:
  - Removes the key from `SessionOverlay`, sets Solaris `OverrideScope::Memory` to `ToolOverrideState::Inherit` for MCP targets, and reconciles back to disk authority.
- **`/fork` inheritance**:
  - `fork_session_at_point` captures parent's `SessionOverlay` and Solaris `session.overrides()?.memory` prior to closing the parent, then re-applies both to the opened child session immediately after `load_session(&child_id)`.
- **Active-branch referential integrity on model/provider hot-reload**:
  - Solaris v0.8.0 rejects `update_surface` with `409 model-in-use` / `409 surface-in-use` if a model or profile still referenced by an open session's live branch is removed. During provider hot-reload, `ReconcileEngine` preserves any still-referenced active model entry from the previous snapshot if removed from disk so live reload degrades gracefully instead of aborting.

### 4. Lightweight Non-Recursive Config Watcher
- On macOS (and unified across Unix), `ConfigWatcher` polls non-recursively at 350ms over only owned config files (`$GROW_HOME/{config.toml,mcp.json}`, `<cwd>/.grow/config.toml`, `<cwd>/.mcp.json`, `<cwd>/AGENTS.md`) and shallow extension directories (`skills/`, `agents/`, `hooks/`, `rules/`), hashing owned file bytes with `blake3` so same-timestamp atomic replacements and late-created/replaced `.grow/` directories are detected reliably with zero FSEvents churn and zero workspace traversal.
- Invalid TOML edits during manual typing log a warning and keep the last valid `DiskConfigSnapshot` active.

### 5. TUI Scope Chooser & Live Refresh
- Pressing `Space` on an MCP server, MCP tool, Skill, or Hook in `ExtensionsModal` opens a lightweight `ModalMessage::ToggleScope` prompt offering:
  - `s` — apply to **this session only** (`OverrideScopeKind::SessionMemory`)
  - `g` — apply **globally (save to config)** (`OverrideScopeKind::GlobalDisk`)
  - `r` — **reset to global** (shown when the selected item currently has a session override)
  - `Esc` / other key — cancel
- Rows render explicit provenance badges (`[disabled · session]`, `[ready · session]`, `[enabled · session]`, `[disabled]`).
- `runtime_handler.rs` handles `McpInitProgress`, `McpServersUpdated`, `SkillsUpdated`, `HooksUpdated`, `ModelsUpdated`, and `ConfigReloaded` to keep the top-bar chip, open modals, model picker, and slash completions synchronized without restarting or reopening UI views.
