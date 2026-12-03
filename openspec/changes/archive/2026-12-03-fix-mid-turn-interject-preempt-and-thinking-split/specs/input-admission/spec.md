# input-admission Specification Delta

## ADDED Requirements

### Requirement: Busy-turn Enter queues as step-boundary steer while Send now triggers immediate model interrupt without splitting thinking blocks
While a turn is active, plain Enter SHALL enqueue the prompt into `DraftQueue` above the composer (remaining editable/removable/holdable) and automatically steer the active turn via Solaris `"steer"` at the next completed tool-step boundary (or submit at the `Idle` boundary if the turn finishes without tools), without preempting active thinking or running tools. Explicitly promoting a queued prompt (empty-composer second Enter or QueuePane "Send now") or directly interjecting (`Ctrl+Enter` / subagent steer) SHALL dispatch Solaris `"interrupt"` with `cancel_running_tools: false` to preempt an in-flight model thinking/streaming call immediately without cancelling running tools or discarding other queued drafts. When Pager renders the interjected user prompt, it SHALL seal the interrupted `sampling_attempt` so late buffered deltas from the aborted request are dropped and never split a single Thinking block across the user prompt bubble.

#### Scenario: Send now during active thinking preempts immediately without splitting the thinking block
- **WHEN** a model call is actively streaming thinking deltas (`req-1`) and the user triggers Send now (second Enter, QueuePane Send now, or `Ctrl+Enter`)
- **THEN** `grow-runtime` dispatches Solaris `"interrupt"` (`cancel_running_tools: false`) aborting `req-1` immediately and starting `req-2` with the user's message, while Pager finishes the partial thinking block above the user bubble, seals `req-1` against late buffered deltas, and renders `req-2` cleanly below the user bubble

#### Scenario: Plain Enter queued during active turn steers cleanly at the next tool-step boundary
- **WHEN** the user presses Enter once while a turn is active so the message enters `DraftQueue` (not held for edit) and the active turn completes a tool call before the next sampling step
- **THEN** `grow-runtime` pops the ready draft and injects it via Solaris `"steer"` before the next `BoundaryCommit`, delivering the user's guidance to the next model step without interrupting the active thinking or running tool
