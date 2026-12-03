## MODIFIED Requirements

### Requirement: Turn failure notices avoid redundant code duplication and surface readable context
`grow-runtime` and Pager SHALL format `RuntimeEvent::TurnFailed` without repeating `code` when `message` is empty or matches `code` (never rendering `[transport] transport`), mapping well-known Solaris error codes to concise readable descriptions and extracting Solaris `v0.13.0` structured error details — including nested `details.transport` (`source`, `status`, `bytes`, `elapsedMs`), `rate-limit` (`status`, `retryAfterMs`), `stream-idle-timeout` (`limit`, `elapsedMs`), `incomplete-stream` (`bytes`, `elapsedMs`), `invalid-stream` (`status`, `code`), `model-error` (`upstream.type`), and `context-overflow` token counts — from top-level `details` or `error.details`.

#### Scenario: Solaris transport failure renders readable explanation without duplicating code
- **WHEN** Solaris emits `turn_failed` with `code = "transport"`, `message = "transport"`, and `details = { "transport": { "source": "stream-read-exception", "elapsedMs": 6120, "bytes": 4820 } }`
- **THEN** `grow-runtime` and Pager render `[transport] stream-read-exception, 4820 B, 6.1s` (and fall back to `[transport] Upstream connection interrupted` when no structured details exist), never repeating `transport` verbatim as `[transport] transport`

#### Scenario: Rate-limit and idle-timeout structured details surface cleanly
- **WHEN** Solaris emits `turn_failed` with `code = "rate-limit"` and `details = { "status": 429, "retryAfterMs": 2000 }`, or `code = "stream-idle-timeout"` with `details = { "limit": 60000, "elapsedMs": 60012 }`
- **THEN** the formatted failure message surfaces the structured fields (`HTTP 429, retry after 2s` and `limit 60s, 60.0s`) alongside the error code

## ADDED Requirements

### Requirement: Solaris automatic attempt retries display status and discard uncommitted failed drafts
`grow-runtime` SHALL propagate Solaris `delta` `(requestRef, attempt)` identity on `RuntimeEvent::TextDelta` / `RuntimeEvent::ReasoningDelta` and project Solaris `WatchStream` `attempt_retry` events as `RuntimeEvent::AttemptRetry`. When `attempt_retry` occurs for `purpose == "turn"` on a root or child conversation, Pager SHALL discard any uncommitted streaming thinking or assistant-text preview blocks belonging to `(requestRef, failedAttempt)` without altering prior committed steps or tool rows, set `TurnActivity::Retrying` with attempt progress (`nextAttempt/maxAttempts`) and concise reason in the turn status indicator (and child `activity_label`), and clear the retrying indicator automatically once the next attempt resumes streaming or the turn settles. Headless JSON output SHALL likewise truncate partial text/thought accumulated during a failed attempt when `hadDelta` is true. Non-turn `attempt_retry` events (e.g. `sideband`, `compaction`, `probe`) SHALL NOT discard foreground turn scrollback or overwrite foreground turn activity.

#### Scenario: Mid-stream transport failure retries cleanly without duplicating partial output
- **WHEN** attempt 1 of a turn streams partial thinking and assistant text under `(requestRef = "req_1", attempt = 1)`, Solaris emits `attempt_retry` with `failedAttempt = 1`, `nextAttempt = 2`, `maxAttempts = 4`, `hadDelta = true`, `code = "transport"`, and `details.transport.source = "stream-read-exception"`, and attempt 2 subsequently streams fresh output
- **THEN** Pager removes attempt 1's provisional thinking and assistant-text blocks from scrollback while keeping earlier committed blocks and tool rows intact, displays `Retrying (2/4 · stream-read-exception)…` during backoff, and clears the retry indicator when attempt 2 streams its fresh output without concatenated fragments

#### Scenario: Pre-delta retry updates status without disturbing committed scrollback
- **WHEN** attempt 1 fails before emitting any delta (`hadDelta = false`) and Solaris emits `attempt_retry` with `nextAttempt = 2`, `maxAttempts = 4`, `code = "rate-limit"`
- **THEN** Pager preserves all existing scrollback entries and updates the active status indicator to `Retrying (2/4 · …)…`

#### Scenario: Non-turn sideband retry does not disrupt foreground turn state
- **WHEN** Solaris emits `attempt_retry` with `purpose = "sideband"` while a root turn is streaming
- **THEN** Pager neither removes foreground streaming blocks nor overrides the foreground turn activity indicator
