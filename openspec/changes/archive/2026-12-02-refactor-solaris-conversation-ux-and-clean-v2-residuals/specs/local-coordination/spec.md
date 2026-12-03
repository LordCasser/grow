## ADDED Requirements

### Requirement: System prompts teach Solaris Conversation coordination rather than deleted v2 subagent tools
Grow's layered system prompts (`primary.md`, `subagent.md`, `extensions/session.md`, `mandatory-core.md`, and `presets.rs`) SHALL describe multi-agent delegation using Solaris SDK's first-class Conversation model (`conversation_spawn`, `conversation_observe`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `task_board`, and `worktree_land`) and SHALL NOT instruct models to call deleted Grow v2 tools (`ask_subagent`, `send_subagent_message`, `ask_parent`, `list_subagent`, `get_subagent_status`, `wait_subagent`).

#### Scenario: Rendered primary and child prompts reference only live Solaris conversation primitives
- **WHEN** Grow renders system prompts for a primary agent or a child conversation profile
- **THEN** primary prompts guide non-blocking delegation with `conversation_spawn`, convergence via `conversation_observe(wait: true)`, consultation via `conversation_ask`, steering via `conversation_send`, and cancellation via `conversation_cancel`, child prompts instruct returning verified results and blockers without referencing `ask_parent` or `send_subagent_message`, and no rendered prompt references deleted v2 subagent tools
