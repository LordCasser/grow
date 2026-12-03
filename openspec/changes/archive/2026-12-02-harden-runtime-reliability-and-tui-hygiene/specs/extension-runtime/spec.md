## ADDED Requirements

### Requirement: MCP tools enforce effective cwd and cancellation and hooks enforce teardown timeouts and scoped persistence
MCP tool invocations MUST evaluate approvals against the effective conversation workspace cwd, honor turn cancellation signals, and record call I/O; session teardown MUST bound `SessionEnd` hooks with a timeout, hook actions MUST persist within the active `grow_home`, and live config domain hashes MUST cover all hot-reloaded settings.

#### Scenario: Cancelled MCP tool call aborts promptly
- **WHEN** a turn cancellation signal fires while an MCP tool call is awaiting response
- **THEN** `wrap_mcp_tool` aborts waiting and returns a `cancelled` error immediately

#### Scenario: Adding and removing hook sources persists cleanly in grow_home
- **WHEN** `HooksAction::Add` and `HooksAction::Remove` run on a `RuntimeHooks` instance bound to a custom `grow_home`
- **THEN** the source path is discovered on reload and persisted/removed in `<grow_home>/config.toml` without mutating the user's global home directory
