## ADDED Requirements

### Requirement: Orchestrator Behavior replaces Clarify and locks foreground agent selection
The session Behavior set SHALL be `Normal | Orchestrator | Plan | Workflow | Goal` (`Clarify` is retired). While `Orchestrator` is active, Grow SHALL bind the foreground conversation to its built-in coordinator instructions, reject foreground `/agent` changes (`locks_primary_agent`), narrow foreground `activeBinding.tools` to read-only domain tools plus host `worktree_land` (without affecting delegated child tool pools), and allow spawning any registered agent as a child conversation.

#### Scenario: Switching to Orchestrator locks foreground agent and narrows domain tools
- **WHEN** the user switches Behavior to `Orchestrator`
- **THEN** the foreground conversation switches to the built-in coordinator prompt, narrows domain tools to read-only inspection plus `worktree_land`, rejects `/agent` switches while active, and allows spawning any registered subagent profile with its full tool pool.

#### Scenario: Leaving Orchestrator restores prior primary agent and unnarrowed tools
- **WHEN** the user switches from `Orchestrator` back to `Normal`
- **THEN** the session restores its prior primary agent instructions, clears `activeBinding.tools` via `null` (preserving MCP tools), and unlocks `/agent` switching.
