## ADDED Requirements

### Requirement: Pasted image submission does not display a recurring draft-recovery toast
Submitting a prompt or interjection containing pasted images MUST retain RAM-only draft tracking and structured diagnostics without displaying a recurring `"Image drafts cannot be restored..."` toast notification.

#### Scenario: User submits a prompt with pasted images
- **WHEN** the user submits a prompt or mid-turn interjection containing one or more pasted images
- **THEN** Pager marks the prompt input as RAM-only and logs the memory-only checkpoint event, without emitting a toast warning about image draft restoration

### Requirement: Subagent metadata updates titles live and on snapshot hydration
`grow-runtime` MUST enrich `SubagentEntry` with the child conversation's resolved `profile_id`, concise `description`, `initial_prompt`, and `model`, and MUST emit `RuntimeEvent::SubagentUpdated` upon child conversation observation and lifecycle transitions; Pager MUST upgrade existing placeholder subagent metadata and parent `SubagentBlock` entries in place.

#### Scenario: Live child conversation starts streaming
- **WHEN** a child conversation spawns and emits watch events (`conversation_state`, `turn_started`, or streaming deltas)
- **THEN** `grow-runtime` emits `RuntimeEvent::SubagentUpdated` with the child's `profile_id`, derived single-line `description`, `initial_prompt`, and `model`, and Pager updates the Subagents pane row, child view header, and parent scrollback `SubagentBlock` away from the raw `conv_<id>` placeholder

#### Scenario: Placeholder subagent receives authoritative metadata later
- **WHEN** a subagent view was initially created from a live event before metadata arrived and subsequently receives `RuntimeEvent::SubagentUpdated` or `RuntimeEvent::Snapshot`
- **THEN** Pager upgrades `subagent_type`, `description`, `model`, and `prompt` in place and marks the parent `SubagentBlock` dirty for redraw

### Requirement: Live turn activity refreshes watchdog heartbeats and resolves child prompt status
Pager MUST refresh `last_prompt_event_at` and clear stale unconfirmed waiting status whenever live runtime turn events arrive for either root or child conversations, and `RuntimeController::query_prompt_status_for` MUST resolve open child `conversation_id`s to their owning session and child turn state.

#### Scenario: Active subagent streams tokens and tools past the watchdog window
- **WHEN** a subagent emits `TurnStarted`, `ReasoningDelta`, `TextDelta`, `ToolCallState`, or `ToolProgress` events
- **THEN** the child view updates `last_prompt_event_at` and clears any stale `ObservationUnknown` status instead of reporting `"Status unconfirmed..."`

#### Scenario: Prompt status watchdog queries a running or completed child conversation
- **WHEN** `RuntimeController::query_prompt_status_for` is invoked with an open child `conversation_id`
- **THEN** the controller locates the owning session, inspects that child conversation's turns and active lifecycle, and returns authoritative `Running` or `Terminal` status rather than `None` (`Unavailable`)

### Requirement: Parent-to-subagent initial prompt renders as a distinct delegated prompt block
Child conversations MUST render the initial prompt delegated by their parent conversation as a distinct delegated user-prompt block (accent stripe, `Delegated from <parent>` header, elevated prompt band, foldable and copyable) across both live execution and history replay without duplication.

#### Scenario: Opening a live running subagent shows its delegated task prompt
- **WHEN** `RuntimeEvent::SubagentUpdated` or `RuntimeEvent::Snapshot` delivers a child conversation's `initial_prompt`
- **THEN** the child scrollback displays a delegated `UserPromptBlock` at the top of the transcript before assistant output, and subsequent refreshes with the same child identity do not duplicate the block

#### Scenario: Replaying a Solaris v3 child conversation preserves the delegated prompt styling
- **WHEN** Pager projects a child conversation from a Solaris v3 `journal.jsonl` (`changes` batch format) via seed-history or offline transcript replay
- **THEN** the child's opening user message is parsed and rendered as a delegated `UserPromptBlock` carrying the same stable identity so prepending seed history never duplicates the live block

### Requirement: Dispatched subagents annotate their agent when distinct from the main agent
When a child conversation runs under a specialized or custom agent profile distinct from the parent's active agent, `grow-runtime` MUST preserve the canonical agent name and Pager MUST display it across the Subagents pane, child view header, child session `agent_name`, parent `SubagentBlock::started`, and the child's delegated prompt header.

#### Scenario: Main agent delegates to a different subagent profile
- **WHEN** the main conversation (`grow` or `orchestrator`) spawns a child conversation using a distinct agent such as `explore` or `software-engineering/software-architect`
- **THEN** `SubagentBlock::started` includes the agent identity, the child view binds `session.agent_name` to that agent, the Subagents pane and child header display the agent label, and the child's delegated prompt header annotates `→ <agent>`

### Requirement: Admitted mid-turn steer interjections and drained queued prompts render in scrollback
When `grow-runtime` durably accepts a mid-turn steer interjection (including while orchestrator is waiting on subagents) or drains a queued draft at an idle boundary, it MUST emit `RuntimeEvent::UserPromptAccepted`, and Pager MUST render the corresponding user prompt block in scrollback without cancelling in-flight tool calls.

#### Scenario: User interjects while orchestrator waits on subagents
- **WHEN** a foreground turn has an active tool call (such as `conversation_observe`) and the user sends a mid-turn interjection (`SendInterject` or queue `Send now`)
- **THEN** `grow-runtime` emits `RuntimeEvent::UserPromptAccepted` with `is_interjection: true` upon steer acceptance, and Pager appends a `UserPromptBlock::interjection` to scrollback while keeping the in-flight tool call tracked until its completion update arrives

#### Scenario: Queued draft auto-drains after a turn completes
- **WHEN** a queued draft in `DraftQueue` is submitted by `drain_next_ready_draft_if_idle`
- **THEN** `grow-runtime` emits `RuntimeEvent::UserPromptAccepted` with a stable `message_id` and Pager appends the prompt once to scrollback
