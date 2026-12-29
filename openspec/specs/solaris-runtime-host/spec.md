# solaris-runtime-host Specification

## Purpose
定义 `crates/grow-runtime` 装配 Solaris Agent SDK 的宿主运行时契约，覆盖流式中断部分输出的只读回放、模型错误策略与上游诊断透传、MCP 工具发现模式及 WatchStream 队列边界。

## Requirements

### Requirement: Display-only cancelled-turn partial output replay

`grow-runtime` SHALL upgrade to `solaris-agent` `>= 2.0.1` (Schema v8, with explicit POSIX `VolumeLock` unlock before file-descriptor close) and project persisted `TurnRecord.partialOutput` (`TurnPartialOutput` anchored by `afterMessageIndex`) during both live `Session` history pagination (`read_messages_page`) and lock-free `SessionInspector` transcript inspection (`inspect_session_transcript_via_server`), interleaving cancelled partial `reasoning` and `text` blocks at their exact causal position without writing synthetic `StoredMessage` records or polluting future LLM projections, enforcing `max_bytes` page budgets after interleaving while keeping real `StoredMessage` pagination cursors monotonic, surfacing an explicit truncation marker when `TurnPartialOutput.truncated` is `true`, and projecting a `"Turn cancelled"` notice in Pager while excluding cancelled partial blocks from `/copy`. When opening or inspecting a persisted session fails with `session-schema-unsupported`, `grow-runtime` SHALL derive the required schema version dynamically from `solaris_agent::SESSION_SCHEMA_VERSION` (and include `details.found` when reported by Solaris) while fault-tolerant session enumeration continues skipping `SessionSummaryStatus::UnsupportedSchema` volumes.

#### Scenario: Resuming or paging a session replays partial output from a cancelled turn

- **WHEN** an active streaming turn emits visible reasoning or text bytes, is cancelled before completion, and the session is subsequently resumed, switched back to, or inspected offline
- **THEN** `grow-runtime` reads `TurnRecord.partialOutput` from Solaris `turns()`, interleaves a display-only partial assistant transcript entry immediately after `afterMessageIndex` (or at the start of the conversation when `afterMessageIndex` is `null`), enforces `max_bytes` pagination budgets and empty-conversation `Before`/`After` cursor termination cleanly, renders a `"Turn cancelled"` notice without polluting `/copy`, and excludes that partial output from subsequent model request projections and token compaction views.

#### Scenario: Legacy pre-v8 session volume is skipped in listings and reports required Schema v8 on direct open

- **WHEN** `$GROW_HOME/state/sessions/` contains a legacy Schema v7 session alongside a Schema v8 session
- **THEN** `list_sessions_in` returns only the compatible Schema v8 session without failing, and directly opening or inspecting the legacy Schema v7 session returns a `session-schema-unsupported` diagnostic naming `v7` and `(v8 required)`.

### Requirement: Host ModelErrorPolicy overflow recovery, KV-stable MCP discovery, and bounded multi-agent watch queues

`grow-runtime` SHALL configure `AgentServerOptions` with a synchronous, lock-free `ModelErrorPolicy` (triggering `ModelErrorDecision::CompactAndRetry` on recoverable vendor-specific context-limit errors when compaction is available and surfacing turn-isolated in-memory `UpstreamRawError.request_id` diagnostics on model-originated failures without cross-turn or sideband leakage), SHALL set `ToolDiscoveryMode::Always` on dynamic `mcp:*` tool pools whenever at least one MCP server is declared in configuration (`!cfg.mcp_servers.is_empty()`, including disk-disabled servers toggled per-session via `/mcp`) and refresh profile surfaces on empty/non-empty MCP hot-reload transitions so background or session-scoped MCP readiness never invalidates the Turn-1 prompt prefix KV cache or `implementationHash`, and SHALL configure bounded `WatchServerOptions` (`max_queue_items >= 4096`, `coalesce_deltas = true`) to absorb concurrent subagent event bursts without spurious `slow-observer` snapshot resets.

#### Scenario: Vendor-specific context overflow triggers in-place compaction and retry

- **WHEN** an upstream gateway returns an HTTP 400/413 context-length error with non-standard error codes on a `turn` request before emitting any streaming deltas and compaction has not yet run for that attempt
- **THEN** `grow-runtime`'s `ModelErrorPolicy` returns `ModelErrorDecision::CompactAndRetry` so Solaris compacts the conversation and retries the turn automatically.

#### Scenario: Declared MCP server preserves Turn-1 prompt prefix and session override compatibility

- **WHEN** `config.toml` declares one or more MCP servers (enabled on disk or enabled per-session via `OverrideScope::Session`) and the user submits Turn 1 before MCP `tools/list` finishes
- **THEN** the root profile mounts `search_tools` and `<deferred_tools>` guidance from Turn 1 via `ToolDiscoveryMode::Always`, keeping both the prompt prefix KV cache and `implementationHash` invariant across MCP connection readiness and `--resume`.

### Requirement: User-scoped deterministic recall and unit-spine budget configuration

`grow-runtime` SHALL parse and validate an optional user-only `[recall]` table in `config.toml` (`max_page_bytes` in `2_048..=65_536` defaulting to `16_384`, and `spine_max_bytes` in `0..=8_192` defaulting to `2_048` where `0` disables `<unit_spine>`), ignore project-level `.grow/config.toml` `[recall]` overrides during trusted config merging, wire the resulting `solaris_agent::RecallOptions` into `ContextOptions.recall` on both the root profile and all synthesized subagent profiles, and refresh open session profiles via `AgentServer::update_surface` on `[recall]` hot-reload without emitting spurious `ModelsUpdated` events.

#### Scenario: Custom recall page and spine budgets propagate to profiles and hot-reload cleanly

- **WHEN** `$GROW_HOME/config.toml` configures `[recall]` with valid `max_page_bytes` and `spine_max_bytes` (while a trusted project `.grow/config.toml` attempts to override `[recall]`) and later updates `[recall]` on disk
- **THEN** `RuntimeConfig` retains the user's `[recall]` values, rejects out-of-range or unknown `[recall]` keys fail-closed, populates `ContextOptions.recall` on root and subagent `ProfileDefinition`s, and updates open session profile surfaces on hot-reload without rebuilding model catalogs.

### Requirement: Turn lifecycle events carry authoritative prompt identity and enforce first-wins terminal gating
`RuntimeEvent::{TurnStarted, TurnCompleted, TurnFailed, TurnCancelled}` SHALL carry `prompt_id: Option<String>` derived from Solaris `requestId` (`grow.<node>.<seq>.<prompt_id>`) or the local bash turn's `prompt_id`. In Pager, `TurnCompleted`, `TurnFailed`, and `TurnCancelled` for `"main"` SHALL NOT call `ensure_streaming_turn_active` or fabricate completion markers from `Idle` state, and SHALL pass the event's own identity (not self-compared against `current_prompt_id`) into `finalize_turn_from_durable_terminal` so duplicate, late, or cross-turn terminals are ignored by the first-wins gate.

#### Scenario: Duplicate or late TurnCompleted while Idle produces no spurious marker
- **WHEN** `"main"` is already `Idle` (e.g., finalized earlier by the watchdog or a prior terminal) and a late `RuntimeEvent::TurnCompleted` arrives
- **THEN** Pager updates session usage if present without resurrecting the turn or appending a `"Worked for 0.0s"` completion marker

#### Scenario: Old or wake TurnCompleted during TurnSubmitting does not kill the new prompt
- **WHEN** Pager is in `TurnSubmitting` for `prompt_new` and `RuntimeEvent::TurnCompleted` arrives for an older turn `turn_old`
- **THEN** Pager ignores the unrelated terminal, leaving `prompt_new` intact without prematurely closing it or clearing pending interactions

### Requirement: Timeline rewind reconstructs host plan, behavior, and draft queue state
`rewind_session_for_at_head` SHALL reconstruct `gate.retained_plan` via `reconstruct_retained_plan_state`, clear `gate.pending_plan_review`, update `state.plan_approved`, and synchronize `"main"`'s post-rewind `activeBinding` (`model`, `effort`, `behavior`, and active primary agent) into runtime state, persisted metadata, and live `RuntimeEvent` broadcasts. Explicit timeline `/rewind` calls SHALL clear stale `DraftQueue` items and emit `RuntimeEvent::QueueUpdated`, whereas `withdraw_prompt_for` SHALL preserve unrelated queued drafts.

#### Scenario: Rewinding past an approved Plan and Behavior switch restores pre-branch host state
- **WHEN** a session switches from `Normal` to `Plan`, approves a plan (`plan_approved == true`), and then executes `/rewind` to a safe point prior to the switch and plan submission
- **THEN** `state.behavior` returns to `Normal`, `state.plan_approved` resets to `false`, `gate.retained_plan` and `gate.pending_plan_review` are cleared, and `RuntimeEvent::BehaviorChanged` is emitted

### Requirement: Detached background tasks and monitors auto-wake main on natural completion unless already observed or killed
In `spawn_tool_notification_pump`, `ToolNotification::TaskCompleted(snap)` SHALL update `gate.background_tasks` and emit `RuntimeEvent::BackgroundTasksUpdated`, and whenever `!snap.block_waited && !snap.explicitly_killed`, SHALL post a wakeable inbox event (`wake = "always"`) to `"main"` for both normal (`exit_code == 0`) and abnormal (non-zero exit or signal) completions as well as monitor natural exits. Tasks already consumed by a blocking waiter (`block_waited == true`) or explicitly killed (`explicitly_killed == true`) SHALL NOT generate a redundant wake event.

#### Scenario: Background command exiting with code 0 wakes main automatically
- **WHEN** a detached background bash command finishes with `exit_code == Some(0)`, `block_waited == false`, and `explicitly_killed == false`
- **THEN** `grow-runtime` updates `background_tasks`, emits `BackgroundTasksUpdated`, and posts a `wake: "always"` inbox event to `"main"` so the agent resumes automatically

#### Scenario: Blocking wait or explicit kill suppresses redundant completion wake
- **WHEN** a background command finishes with `block_waited == true` or `explicitly_killed == true`
- **THEN** `grow-runtime` updates `background_tasks` and emits `BackgroundTasksUpdated` without posting an inbox wake to `"main"`

### Requirement: Ordered per-subscriber runtime event transport preserves non-delta control events without reordering
`RuntimeController` and `RuntimeEventSender` SHALL deliver `RuntimeEventEnvelope`s to each subscriber via a single FIFO-ordered per-subscriber queue (`RuntimeEventReceiver`) using synchronous non-blocking `send` and weak-reference dead-subscriber pruning. Only high-frequency streaming delta events (`TextDelta`, `ReasoningDelta`, `ToolProgress`) SHALL be eligible for in-place tail coalescing (strictly behind any non-delta event barrier and without crossing turn, attempt, or text/reasoning kind boundaries) and bounded per-subscriber shedding (`max_delta_items`, `max_delta_bytes`). All non-delta control, lifecycle, tool-state, interaction, queue, retry, and snapshot events SHALL remain lossless and SHALL NOT overtake preceding retained streaming deltas.

#### Scenario: Heavy streaming delta burst preserves ordering and drops no control events
- **WHEN** a subscriber does not drain while thousands of `TextDelta`, `ReasoningDelta`, and `ToolProgress` frames interleave with `TurnStarted`, `ToolCallState`, `QueueUpdated`, `AttemptRetry`, and `TurnCompleted`
- **THEN** contiguous compatible streaming deltas coalesce in place behind control barriers, no non-delta control or lifecycle event is dropped, and `TurnCompleted` is never delivered before preceding retained deltas of the same turn

#### Scenario: Stalled subscriber exceeding delta budget sheds only streaming deltas and reports lag
- **WHEN** a stalled subscriber accumulates unread streaming delta frames exceeding `max_delta_items` or `max_delta_bytes` while non-delta lifecycle events are also queued
- **THEN** the queue sheds only oldest streaming deltas (compacting tombstones to keep memory bounded), surfaces `RuntimeRecvError::Lagged(n)` to the subscriber, and still delivers every queued non-delta control and lifecycle event in exact FIFO order

#### Scenario: Dropped subscribers are pruned without blocking active senders or peers
- **WHEN** one of multiple subscribers is dropped or stops draining
- **THEN** `RuntimeEventSender::send` returns synchronously without awaiting, continues delivering normally to active subscribers, and prunes dropped subscribers without leaking memory
