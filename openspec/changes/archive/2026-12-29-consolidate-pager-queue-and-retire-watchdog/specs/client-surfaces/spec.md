## REMOVED Requirements

### Requirement: Agent tree status reconciliation preserves freshness and binding
**Reason**: Superseded by Grow v3's in-process runtime and lossless control/lifecycle event delivery; v2's timer-driven `poll_stalled_prompt_submissions` / `Effect::QueryPromptStatus` / `TaskResult::PromptStatusResolved` periodic probing loop caused false `"Status unconfirmed…"` banners during slow hooks and duplicated external-daemon reconciliation machinery that no longer applies in-process.
**Migration**: Replaced by `In-process agent tree reconciliation preserves freshness and binding without timer polling`, using lossless live lifecycle events, deterministic `CancelTurn` / `PromptWithdrawalComplete` completion reconciliation, and event-driven live `RuntimeEvent::Snapshot` resyncs.

### Requirement: In-process runtime tool artifacts, prompt status, and structured tool outputs
**Reason**: The embedded `Effect::QueryPromptStatus` + synthetic `response_control_epoch = "in-process"` compatibility clause is retired along with the v2 polling watchdog.
**Migration**: Replaced by `In-process runtime tool artifacts, event-driven turn reconciliation, and structured tool outputs`, preserving `session_files_dir` and Watch-projected tool `raw_input`/`raw_output` contracts while retiring `Effect::QueryPromptStatus` and `response_control_epoch = "in-process"`.

### Requirement: Live turn activity refreshes watchdog heartbeats and resolves child prompt status
**Reason**: Pager no longer runs watchdog heartbeat timers (`last_prompt_event_at` / `ObservationUnknown`), so active turns never decay into stale `"Status unconfirmed…"` banners.
**Migration**: Replaced by `Child conversation status queries and snapshot hydration settle without watchdog heartbeats`.

## ADDED Requirements

### Requirement: In-process agent tree reconciliation preserves freshness and binding without timer polling

In the in-process v3 runtime, Pager SHALL reconcile root and child turn lifecycle state via lossless live runtime events (`TurnStarted`, `TurnCompleted`, `TurnFailed`, `TurnCancelled`, `SubagentUpdated`), deterministic completion paths (`PromptResponse`, `TurnCancelResolved`, `PromptWithdrawalComplete`), and event-driven authoritative `RuntimeEvent::Snapshot` resyncs—without periodic timer-based `QueryPromptStatus` polling or synthetic `"in-process"` control epochs. Every asynchronous turn-reconciliation or cancel-resolution reply SHALL validate `agent_id`, `session_id`, `session_binding_epoch`, and `prompt_id` so a reply from an earlier binding never mutates a rebound view or closes a newer turn.

#### Scenario: Live snapshot settles a stuck child view and reconciles an open root turn
- **WHEN** a `WatchStream` `slow-observer` reconnect or lag recovery delivers a live `RuntimeEvent::Snapshot` while a child view still appears busy (with `SubagentEntry.lifecycle` terminal) and the root view has an open turn
- **THEN** Pager immediately settles the finished child view from the snapshot and emits a single binding-checked `Effect::ReconcileTurnOnSnapshot` for the root turn rather than polling on a timer

#### Scenario: Cancel during TurnSubmitting or failed withdrawal settles without hanging
- **WHEN** the user cancels while a prompt is still `TurnSubmitting` (before Solaris creates a turn) or `withdraw_prompt_for` fails after cancellation already settled
- **THEN** `TurnCancelResolved` or `PromptWithdrawalComplete` reconciles the authoritative in-process `PromptStatusSnapshot` once and transitions `TurnCancelling` cleanly to `Idle` (or reverts to `TurnRunning` with an error toast if cancellation failed while the turn is still running)

#### Scenario: Reply belongs to an earlier binding or prompt
- **WHEN** a `TurnReconciled` or `TurnCancelResolved` reply arrives after the agent view has rebound to a different session, incremented `session_binding_epoch`, or moved to a newer `prompt_id`
- **THEN** Pager discards the stale reply without altering the new view's state or closing the active turn

### Requirement: In-process runtime tool artifacts, event-driven turn reconciliation, and structured tool outputs

The runtime SHALL create the per-session files directory before initializing `ResourcesPersistence` so terminal logs write inside the session directory rather than `/dev`. Pager SHALL NOT emit periodic `Effect::QueryPromptStatus` probes or synthetic `response_control_epoch = "in-process"` identity checks; instead, in-process turn reconciliation on cancel completion, withdrawal failure, and live `RuntimeEvent::Snapshot` resyncs SHALL query `RuntimeController::query_prompt_status_for` directly and consume its typed `PromptStatusSnapshot`. Watch-projected tool events SHALL carry cached tool arguments and structured `ToolOutput` payloads for UI rendering without polluting LLM tool outputs or logging spurious diff deserialization warnings on plain-text strings.

#### Scenario: New session initializes terminal resource persistence in its own directory
- **WHEN** `build_session_toolset` runs for a fresh session whose `session_files_dir` does not yet exist
- **THEN** `session_files_dir` is created before `ResourcesPersistence::local` initializes and resource/terminal paths stay inside `session_files_dir`

#### Scenario: Slow submission stays cleanly in TurnSubmitting without synthetic epoch warnings
- **WHEN** a submitted prompt remains in `TurnSubmitting` while a `UserPromptSubmit` hook runs beyond 2 seconds in the in-process runtime
- **THEN** Pager fires no periodic `QueryPromptStatus` probe and displays no `"Status unconfirmed…"` or control-epoch mismatch warning, settling deterministically when `TurnStarted`, `QueueUpdated`, or `PromptResponse(Err)` arrives

#### Scenario: Edit tool completes and renders structured diff hunks cleanly
- **WHEN** an edit tool (`search_replace` or `write`) completes via `grow-runtime`
- **THEN** `RuntimeEvent::ToolCallState` supplies `raw_input` and structured `raw_output` so Pager extracts edit hunks without warning, and non-object `raw_output` values are ignored cleanly by `extract_edit_hunks`

### Requirement: Child conversation status queries and snapshot hydration settle without watchdog heartbeats

In the in-process v3 runtime, Pager SHALL NOT maintain polling watchdog heartbeat timers (`last_prompt_event_at` / `ObservationUnknown`) that mark long-running root or child turns as unconfirmed; `RuntimeController::query_prompt_status_for` MUST continue resolving open child `conversation_id`s to their owning session and child turn state, and authoritative `RuntimeEvent::Snapshot` hydration MUST settle finished child views cleanly.

#### Scenario: Active subagent streams tokens and tools for an arbitrary duration without watchdog warnings
- **WHEN** a subagent runs and streams `TurnStarted`, `ReasoningDelta`, `TextDelta`, `ToolCallState`, or `ToolProgress` events past 30 seconds
- **THEN** Pager arms no watchdog timer and never displays `"Status unconfirmed…"` for the child view

#### Scenario: Prompt status query resolves a running or completed child conversation
- **WHEN** `RuntimeController::query_prompt_status_for` is invoked with an open child `conversation_id`
- **THEN** the controller locates the owning session, inspects that child conversation's turns and active lifecycle, and returns authoritative `Running` or `Terminal` status rather than `None`

### Requirement: Pager projects server queue state through a single per-session prompt_id source of truth

Pager SHALL project server-authoritative queue state and unconfirmed in-flight optimistic echoes through a single per-session `ServerQueueProjection` owned by `AgentSession` keyed by `prompt_id`, without maintaining duplicate `AppView`-level `shared_prompt_queues` or `optimistic_prompt_echoes` hash maps. Authoritative `RuntimeEvent::QueueUpdated` and live same-session `RuntimeEvent::Snapshot` broadcasts SHALL confirm matching optimistic echoes, preserve still-unconfirmed tail echoes (so an in-flight checkpointed send is never silently dropped), and automatically dispatch any parked Send-Now `Effect::QueueInterject` with the confirmed item's version. Session rebind (`bind_session_id` / `unbind_session_id`), replay entry (`begin_replay_window`), full replay `Snapshot` hydration, and explicit `/rewind` (`dispatch_rewind_success`) SHALL clear stale optimistic echoes so queue state never leaks across sessions or `/rewind`.

#### Scenario: Partial confirmation preserves still-unconfirmed echoes and dispatches parked Send-Now
- **WHEN** the user submits two plain prompts `P1` and `P2` while a turn is running (creating unconfirmed echoes `[P1, P2]`), triggers Send-Now on `P1` before confirmation, and then receives `RuntimeEvent::QueueUpdated([P1(v1)])`
- **THEN** `ServerQueueProjection` marks `P1` confirmed, retains `P2` as unconfirmed at the tail (`[P1(v1), P2]`), clears `P1` from the unconfirmed set, and emits `Effect::QueueInterject { id: P1, expected_version: 1 }`

#### Scenario: Switching sessions or receiving a rewind snapshot clears stale server queue state
- **WHEN** an `AgentView` holds queued items or an unconfirmed optimistic echo for session A and either binds to session B (`bind_session_id`), unbinds (`unbind_session_id`), or receives a `/rewind` `RuntimeEvent::Snapshot` with an empty `draft_queue`
- **THEN** `ServerQueueProjection` clears all items, unconfirmed markers, and parked Send-Now state from session A and re-syncs the QueuePane
