## ADDED Requirements

### Requirement: Project selection remains usable during background MCP startup
Pager SHALL let the user resolve or skip a pending project choice while MCP connections change. Each placeholder SHALL start at most one session and preserve its initial input.

#### Scenario: Select the current directory during a partial handshake
- **WHEN** the project picker is open, one server is ready and another is still connecting, and the user confirms the current directory or presses Escape
- **THEN** the selected session starts immediately, the composer retains the draft, and the first submitted prompt reaches that session once.

#### Scenario: A command starts the session before project selection
- **WHEN** a command requires the deferred session during MCP initialization and MCP finishes before session creation returns
- **THEN** the command starts the session in the current directory, dismisses the picker and preserves its draft. Later actions and progress updates cannot launch a duplicate session.
