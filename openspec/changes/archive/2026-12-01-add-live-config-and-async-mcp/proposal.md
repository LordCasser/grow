# Change: Async Background MCP Loading, Full Hot-Reload & Three-Layer Session Config Overlay

## Why

Grow 3.0.0 migrated its orchestration core to `solaris-agent`, but MCP loading, configuration updates, and extension toggling still exhibit three architectural gaps compared to Grow 2.x and long-term host ergonomics:

1. **Startup / Session Open Latency & Static MCP Registration**: `open_or_create_volume` currently waits up to 3 seconds synchronously for MCP handshakes and bakes only ready MCP tools into static `registered_tools`. Slow or late-connecting MCP servers cannot enter a running session without restarting it, and server-pushed `notifications/tools/list_changed` events are not observed.
2. **No Full Live Hot-Reload**: External edits to `$GROW_HOME/config.toml`, `<cwd>/.grow/config.toml`, `mcp.json`/`.mcp.json`, `skills/`, `hooks/`, `agents/`, or `AGENTS.md` do not dynamically reconcile into an active Solaris `AgentServer` / `Session` or open TUI modals.
3. **Single-Scope Mutation Coupling**: Toggling an MCP server, MCP tool, Skill, or Hook in the TUI always rewrites global disk configuration directly. Users cannot disable an MCP server or extension exclusively for the current session in memory without mutating disk files, nor choose whether a toggle applies to the current session or globally.

With `solaris-agent v0.8.0` frozen and shipping native `AgentServer::update_surface`, dynamic `ToolPoolConfig::dynamic` (`tool_groups`), two-phase `refresh_open_session_skills`, `Session::set_overrides(..., OverrideScope::Memory | Session)`, `Session::list_tools`, and `WatchStream` `tools_changed`, Grow can close all three gaps natively without proxy-tool hacks.

## What Changes

- **Upgrade `grow-runtime` to `solaris-agent v0.8.0`**:
  - Move all MCP tools out of static `registered_tools` (`group = "default"`) into per-server dynamic Solaris tool groups (`mcp:<server>`, `kind = "mcp"`, `delivery = Deferred`) attached via `ProfileOptions::tool_pool = Some(ToolPoolConfig::dynamic(vec!["mcp:*"]))` and updated live via `AgentServer::update_surface`.
  - Support `CompactOptions.tools_mode` and project Solaris `tools_changed` watch events.
- **Event-Driven Async Background `McpPool` (`crates/codegen/mcp`)**:
  - Add non-blocking `sync_configs_background`, typed `McpPoolEvent` broadcast (`Progress`, `ServerUpdated`, `ToolsListChanged`), per-slot generation guards against superseded handshakes, `rmcp` `ClientHandler::on_tool_list_changed` handling, and non-blocking `list_servers_now` snapshots.
  - Eliminate the 3-second synchronous MCP wait from session creation/loading; stream real-time MCP connection progress (`RuntimeEvent::McpInitProgress`) and server updates (`RuntimeEvent::McpServersUpdated`) to clients.
- **Three-Layer Config Architecture & Hot-Reload (`crates/grow-runtime/src/live_config.rs`)**:
  - Separate **Layer 1 (`DiskConfigSnapshot`)**, **Layer 2 (`SessionOverlay` — ephemeral in-memory tri-state overrides + Solaris `OverrideScope::Memory`)**, and **Layer 3 (`EffectiveConfig = Disk ⊕ SessionOverlay`)**.
  - Add a lightweight config/skills/hooks/agents watcher (non-recursive metadata + owned-file blake3 comparison on macOS per `configuration-rules` spec) with `ConfigEchoGuard` self-write suppression and a unified `ReconcileEngine` driving `AgentServer::update_surface` (providers/models with active-branch retention, profiles, `tool_groups`, `workspace_instructions`, and two-phase `refresh_open_session_skills: true`), `McpPool`, `RuntimeHooks`, and `LiveToolGateState`.
  - Preserve `SessionOverlay` across disk hot-reloads; clear the matching overlay key on global disk persist; clone parent `SessionOverlay` + Solaris `Memory` overrides into child sessions on `/fork`; keep session-only overrides ephemeral (not written to `grow-session.json` or disk config).
- **TUI Scope Chooser & Live Refresh (`crates/codegen/pager`)**:
  - Prompt with an inline scope chooser (`[s] this session only`, `[g] global (save to config)`, plus `[r] reset to global` when overridden) when toggling MCP servers, MCP tools, Skills, or Hooks in `/mcps`, `/skills`, and `/hooks`.
  - Surface effective state and provenance badges (`[disabled · session]`, `[ready · session]`, `[disabled]`) and live-update open modals, model catalog, slash commands, and top-bar `MCP (connected/total)` chip from `RuntimeEvent`s.

## Impact

- Affected specs: `extension-runtime`, `configuration-rules`, `client-surfaces`.
- Affected crates: `crates/codegen/mcp`, `crates/grow-runtime`, `crates/codegen/pager`.
- No edits to external read-only `solaris-agent` repository.
