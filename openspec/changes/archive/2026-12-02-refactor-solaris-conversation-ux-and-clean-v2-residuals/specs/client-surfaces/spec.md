## ADDED Requirements

### Requirement: Session usage status omits misleading pending prefix
The top-right session usage status indicator SHALL display compact token and cache metrics (`<tokens> tok · <cache>`) without prepending a `"pending · "` state label during active turns or running child conversations.

#### Scenario: Active turn renders clean usage metrics without pending label
- **WHEN** a primary session is actively running a turn or has running child conversations
- **THEN** the top-right status slot displays token and cache usage (preserving `≥` and `~` telemetry qualifiers only when usage or cache data is incomplete) without a `"pending · "` prefix

### Requirement: Runtime projects Solaris built-in tool inputs and outputs
`grow-runtime` SHALL populate `RuntimeEvent::ToolCallState.raw_input` and `raw_output` from Solaris `session.tool_value(&call_ref)` (`prepared` / `rawArguments`, `receiptContent` / `output` / `result`) whenever `LiveToolGateState` does not hold cached host-tool I/O, and transcript replay SHALL parse structured JSON tool results when available.

#### Scenario: Solaris native control tool emits structured input and output
- **WHEN** Solaris executes a native reserved tool such as `conversation_observe`, `conversation_ask`, `conversation_send`, `conversation_cancel`, `load_skill`, or `search_skills`
- **THEN** `grow-runtime` projects its structured arguments into `raw_input` and its structured receipt into `raw_output` on `RuntimeEvent::ToolCallState`

### Requirement: Solaris SDK system control primitives render as system actions distinct from ordinary tools
Pager SHALL classify Solaris SDK control primitives and host coordination controls distinctly from ordinary domain tools:
- `task_board` and `conversation_spawn` SHALL be suppressed from scrollback tool rows because TodoPane and Conversation lifecycle rows own their presentation.
- `conversation_observe` SHALL be suppressed from scrollback tool rows and, when `wait: true`, SHALL surface as a parkable `WaitingReason::ConversationObserve` status naming resolved target conversations (`Waiting on <subject>…` or `Waiting on conversations…`); when `wait` is false or omitted, it SHALL NOT surface a blocking wait.
- Explicit cross-conversation and SDK control actions (`conversation_ask`, `conversation_send`, `conversation_cancel`, `conversation_consulted`, `worktree_land`, `search_skills`, `recall_context`, `read_artifact`) SHALL render as visually distinct system actions (`accent_system` styling, human-readable verbs, resolved target conversation labels) excluded from ordinary `"Running N tools"` verb-group collapsing.
- `load_skill`, `search_tools`/`search_tool`, `use_tool`, and `ask_user` SHALL map directly by canonical tool name without requiring legacy v2 `raw_input.variant` tags, and live tool updates SHALL NOT re-emit duplicate `ToolCall` starts for already-tracked or suppressed calls.

#### Scenario: Blocking conversation_observe displays resolved conversation wait instead of Run tool
- **WHEN** the parent conversation invokes `conversation_observe` with `{"conversationIds": ["conv_1"], "wait": true}` while `conv_1` is running as `explore` with description `Check quota parser`
- **THEN** no raw `conversation_observe` tool row is added to scrollback, and the turn status spinner displays a parkable wait naming the target conversation (`Waiting on Explore · Check quota parser…`)

#### Scenario: Cross-conversation ask and send render as distinct system actions
- **WHEN** a conversation invokes `conversation_ask` or `conversation_send` targeting a child conversation
- **THEN** Pager renders a system-styled action row (`Ask conversation → <target>` or `Send to conversation → <target>`) with structured `CommunicationBody` content and does not fold it into an ordinary `"Running N tools"` group

### Requirement: TUI eliminates v2 foreground-subagent blocking ghosts and adopts Solaris Conversation terminology
Pager SHALL NOT infer blocking foreground waits from child `is_background` flags or legacy `_meta.subagentBackground` markers, and SHALL present child lifecycle, task groups, activity summaries, and idle watcher cues using Solaris Conversation terminology (`Conversations`, `Conversation <agent> started / finished / failed / cancelled` without v2 `result delivered` copy, `N conversation(s) still running`, `Started/Running N conversations`).

#### Scenario: Running child conversation does not trigger spurious foreground wait
- **WHEN** a child conversation is spawned via `conversation_spawn` and the parent turn pauses between model events without an active blocking `conversation_observe`
- **THEN** the parent's resolved waiting reason is `WaitingReason::Model` (`Waiting for response…`), not a legacy subagent foreground block

#### Scenario: Conversation lifecycle and tasks surfaces use Conversation terminology
- **WHEN** a child conversation starts, finishes, fails, or is cancelled
- **THEN** the parent scrollback shows `Conversation <agent> started / finished / failed / cancelled` without v2 `result delivered` / `no result delivered` wording, the tasks pane groups children under `Conversations`, and the idle watcher cue reads `N conversation(s) still running`
