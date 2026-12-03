## ADDED Requirements

### Requirement: Unnarrowed tool mode clears `activeBinding.tools` with `null`
When an agent or behavior transition does not restrict the session's toolset, Grow SHALL send `{"type": "tools", "tools": null}` rather than a static core tool allowlist so dynamic MCP tool groups (`mcp:*`) remain accessible.

#### Scenario: Switching agent or behavior back to unnarrowed mode preserves MCP tools
- **WHEN** a session switches from a narrowed mode (such as `Plan` pre-approval or a read-only agent) back to an unnarrowed primary agent or `Normal` behavior
- **THEN** Grow sends `{"type": "tools", "tools": null}` and dynamic `mcp:*` tools remain active.
