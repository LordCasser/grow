## MODIFIED Requirements

### Requirement: Busy-turn Enter queues as step-boundary steer while Send now triggers immediate model interrupt without splitting thinking blocks
While a turn is active, plain Enter SHALL enqueue the prompt into `DraftQueue` above the composer (preserving the client `prompt_id` as the queue item identity and remaining editable/removable/holdable) and automatically steer the active turn via Solaris `"steer"` only at a completed tool-step boundary where no other foreground tool calls or pending interactions remain active on `"main"` (excluding `ToolCallLifecycle::Backgrounded` transitions, or submitting at the `Idle` boundary if the turn finishes without tools), without preempting active thinking or sibling running tools in the same batch. When `[ui].combine_queued_prompts` is enabled, idle and step-boundary drains SHALL merge consecutive unheld plain text drafts into one model submission while emitting one `UserPromptAccepted` bubble per merged item and stopping at held, image, skill, slash, or bash items. Explicitly promoting a queued prompt (empty-composer second Enter or QueuePane "Send now") or directly interjecting (`Ctrl+Enter` / subagent steer) SHALL dispatch Solaris `"interrupt"` with `cancel_running_tools: false` to preempt an in-flight model thinking/streaming call immediately without cancelling running tools or discarding other queued drafts; if Send now is triggered while a prompt is still an unconfirmed optimistic echo, Pager SHALL park the intent and automatically dispatch `Effect::QueueInterject` once the confirming `RuntimeEvent::QueueUpdated` arrives with the matching `prompt_id`. When Pager renders the interjected user prompt, it SHALL seal the interrupted `sampling_attempt` so late buffered deltas from the aborted request are dropped and never split a single Thinking block across the user prompt bubble.

#### Scenario: Send now during active thinking preempts immediately without splitting the thinking block
- **WHEN** a model call is actively streaming thinking deltas (`req-1`) and the user triggers Send now (second Enter, QueuePane Send now, or `Ctrl+Enter`)
- **THEN** `grow-runtime` dispatches Solaris `"interrupt"` (`cancel_running_tools: false`) aborting `req-1` immediately and starting `req-2` with the user's message, while Pager finishes the partial thinking block above the user bubble, seals `req-1` against late buffered deltas, and renders `req-2` cleanly below the user bubble

#### Scenario: Plain Enter queued during active turn steers cleanly at the next tool-step boundary
- **WHEN** the user presses Enter once while a turn is active so the message enters `DraftQueue` (not held for edit) and the active turn completes its foreground tool batch before the next sampling step
- **THEN** `grow-runtime` pops the ready draft (or combined plain drafts when `combine_queued_prompts` is enabled) and injects it via Solaris `"steer"` before the next `BoundaryCommit`, delivering the user's guidance to the next model step without interrupting active thinking or running tools

#### Scenario: Concurrent tool batch waits until sibling foreground tools settle before steering
- **WHEN** the user presses Enter once while a turn is active with concurrent foreground tool calls `[T1, T2]` so the message enters `DraftQueue` (not held for edit) and `T1` finishes while `T2` is still running
- **THEN** `grow-runtime` leaves the draft in `DraftQueue` while `T2` runs, and only pops and injects it via Solaris `"steer"` once all foreground tools and pending interactions in the batch settle

#### Scenario: Send now pressed before QueueUpdated confirms dispatches automatically upon confirmation
- **WHEN** the user queues a plain prompt during an active turn (creating an optimistic echo keyed by `prompt_id`) and immediately presses Enter on the empty composer before `RuntimeEvent::QueueUpdated` arrives
- **THEN** Pager parks the Send now intent under `prompt_id`, and upon receiving `RuntimeEvent::QueueUpdated` containing the matching `DraftQueueItem.id == prompt_id` clears the optimistic echo marker and dispatches `Effect::QueueInterject` with the item's authoritative version

## ADDED Requirements

### Requirement: Optimistic server-queue echoes reconcile deterministically across direct submission, idle drain, and failure
When `submit_prompt_with_skills_for` takes the direct `submit_parts` path while `"main"` is not active (including turn-end TOCTOU races and `"paused"` conversations), `grow-runtime` SHALL emit `RuntimeEvent::UserPromptAccepted` keyed by the client `prompt_id` (deduplicated against any already-painted local user bubble) and `RuntimeEvent::QueueUpdated` with the authoritative `DraftQueue` snapshot so client optimistic echoes are retired and never trap subsequent idle submissions in a self-sustaining queue loop. Watch-driven idle draining on `"main"` SHALL share the same drain path as explicit idle draining, passing the draft's `prompt_id` into `compose_prompt_request_id` and emitting `RuntimeEvent::UserPromptAccepted` for each drained item. Failed optimistic submissions SHALL retire their echo and re-sync the QueuePane.

#### Scenario: Immediate server send races with turn completion
- **WHEN** Pager routes a prompt through immediate server send (pushing an optimistic echo into `shared_queue`), and `"main"` settles to `idle` before `submit_prompt_with_skills_for` checks active state
- **THEN** `grow-runtime` submits the prompt directly, emits `RuntimeEvent::UserPromptAccepted` with `message_id == Some(prompt_id)` and `RuntimeEvent::QueueUpdated([])`, and Pager retires the optimistic echo, renders the user prompt bubble once, and returns `shared_queue` to empty so subsequent idle sends and local-queue items are not blocked

#### Scenario: Queued draft drains automatically at WatchStream idle boundary
- **WHEN** a prompt queued in `DraftQueue` drains automatically upon `"main"` transitioning to `idle` in `project_watch_event`
- **THEN** `grow-runtime` submits it with `compose_prompt_request_id(session, Some(&draft.id))` and emits `RuntimeEvent::UserPromptAccepted` so Pager renders the user's prompt bubble above the drained turn's assistant reply

### Requirement: QueuePane edit hold preserves item content revision across Hold, Save, Remove, and Release
`DraftQueueItem.version` SHALL represent the queued item's content revision and SHALL remain unchanged across `hold_for_edit` and `release_edit` (while `DraftQueue.version` increments on all queue mutations and `item.version` increments on `edit_text`). `queue_hold_for_edit_for` SHALL validate the optional `expected_version` and reject conflicting active holds, returning the confirmed `item.version` so Pager's `Effect::QueueHoldEdit` confirms the hold and subsequent `QueueEdit` or `QueueRemove` passes optimistic concurrency verification.

#### Scenario: Holding, editing, and saving a queued server prompt succeeds end-to-end
- **WHEN** the user opens edit mode on a server-queued item at version `1`, confirms the hold, edits its text, and presses Enter to save
- **THEN** `hold_for_edit` locks the item while returning confirmed version `1`, Pager enters `EditingQueued` without version-mismatch cancellation, and `QueueEdit` with `expected_version = 1` updates the text, releases the hold, and advances `item.version` to `2`

### Requirement: Prompt status watchdog queries are strictly scoped when prompt_id is supplied
When `query_prompt_status_for` is called with an explicit `prompt_id = Some(pid)` and neither conversation turns (matched by `turnId` or `requestId`) nor `DraftQueue` (matched by `item.id == pid`) contains `pid`, it SHALL return `PromptStatusSnapshot::Absent` and SHALL NOT fall back to unscoped `is_conversation_active` or `turns.last()` results from prior turns.

#### Scenario: Slow admission hook triggers watchdog before turn creation
- **WHEN** a newly submitted prompt remains in `TurnSubmitting` longer than the watchdog delay while `UserPromptSubmit` hook is running and a previous turn already completed
- **THEN** `query_prompt_status_for(..., Some(new_prompt_id))` returns `PromptStatusSnapshot::Absent` rather than returning the previous turn's `Terminal` status
