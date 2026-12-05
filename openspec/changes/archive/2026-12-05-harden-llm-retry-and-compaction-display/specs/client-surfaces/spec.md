## MODIFIED Requirements

### Requirement: Solaris automatic attempt retries display status and discard uncommitted failed drafts
`grow-runtime` SHALL propagate Solaris `delta` `(requestRef, attempt)` identity on `RuntimeEvent::TextDelta` / `RuntimeEvent::ReasoningDelta` and project Solaris `WatchStream` `attempt_retry` events as `RuntimeEvent::AttemptRetry`. When `attempt_retry` occurs for `purpose == "turn"` on a root or child conversation, Pager SHALL discard any uncommitted streaming thinking or assistant-text preview blocks belonging to `(requestRef, failedAttempt)` without altering prior committed steps or tool rows, set `TurnActivity::Retrying` with attempt progress (`nextAttempt/maxAttempts`), scheduled backoff wait (`delay_ms`), and concise reason in the turn status indicator (and child `activity_label`), and clear the retrying indicator automatically once the next attempt resumes streaming or the turn settles. Headless JSON output SHALL likewise truncate partial text/thought accumulated during a failed attempt when `hadDelta` is true. Non-turn `attempt_retry` events (e.g. `sideband`, `compaction`, `probe`) SHALL NOT discard foreground turn scrollback or overwrite foreground turn activity.

#### Scenario: Mid-stream transport failure retries cleanly without duplicating partial output
- **WHEN** attempt 1 of a turn streams partial thinking and assistant text under `(requestRef = "req_1", attempt = 1)`, Solaris emits `attempt_retry` with `failedAttempt = 1`, `nextAttempt = 2`, `maxAttempts = 10`, `delayMs = 8000`, `hadDelta = true`, `code = "transport"`, and `details.transport.source = "stream-read-exception"`, and attempt 2 subsequently streams fresh output
- **THEN** Pager removes attempt 1's provisional thinking and assistant-text blocks from scrollback while keeping earlier committed blocks and tool rows intact, displays `Retrying (2/10 in 8s · stream-read-exception)…` during backoff (omitting `in …` when `delayMs == 0`), and clears the retry indicator when attempt 2 streams its fresh output without concatenated fragments

#### Scenario: Pre-delta retry updates status without disturbing committed scrollback
- **WHEN** attempt 1 fails before emitting any delta (`hadDelta = false`) and Solaris emits `attempt_retry` with `nextAttempt = 2`, `maxAttempts = 4`, `delayMs = 0`, `code = "rate-limit"`
- **THEN** Pager preserves all existing scrollback entries and updates the active status indicator to `Retrying (2/4 · …)…`

#### Scenario: Non-turn sideband retry does not disrupt foreground turn state
- **WHEN** Solaris emits `attempt_retry` with `purpose = "sideband"` while a root turn is streaming
- **THEN** Pager neither removes foreground streaming blocks nor overrides the foreground turn activity indicator

## ADDED Requirements

### Requirement: Context compaction completion renders chronologically without turn-end deferral
When `RuntimeEvent::CompactionSettled` arrives with `compacted == true`, Pager SHALL route both `SessionEvent::CompactionCompleted` and zero-token compaction lifecycle notices through `StreamUpdateTracker::record_compaction_block` rather than buffering a single `PendingCompaction` slot until `finish_turn()`. When no uncommitted active streaming preview entry exists, the compaction block SHALL append immediately at the scrollback tail; when background compaction settles concurrently with active streaming, it SHALL insert immediately before the earliest uncommitted active streaming preview entry (`insert_block_before`) so `current_agent_msg` stays at `is_last == true` in `pager-minimal` (preventing premature print-once commits, dropped trailing deltas, or permanently printed retry-discarded drafts). Multiple compactions within one long-running turn SHALL each remain visible in scrollback in order, and a later unrelated `TurnFailed` SHALL appear after subsequent post-compaction activity rather than directly beneath a deferred compaction event.

#### Scenario: Multi-compaction turn preserves every compaction in order ahead of later failure
- **WHEN** a single turn completes two context compactions (`400k -> 20k`, then `492.5k -> 15.4k`) followed by additional assistant/tool output and a later unrelated `TurnFailed`
- **THEN** scrollback renders both `CompactionCompleted` blocks at the points where each compaction settled, followed by the post-compaction assistant/tool blocks and finally the `TurnFailed` block, without dropping the first compaction or teleporting the second compaction directly above `TurnFailed`.

#### Scenario: Background compaction settling mid-stream preserves active streaming tail and retry discard
- **WHEN** background compaction emits `CompactionSettled { compacted: true, before_tokens: Some(400_000), after_tokens: Some(20_000) }` while an assistant response is actively streaming (`current_agent_msg` uncommitted, optionally preceded by a committed or uncommitted `current_thinking` block)
- **THEN** `record_compaction_block` inserts `CompactionCompleted` before the earliest uncommitted streaming preview entry so `current_agent_msg` remains the final uncommitted entry, subsequent `TextDelta` chunks continue appending into it, and a subsequent mid-stream `AttemptRetry` still discards the provisional draft cleanly.
