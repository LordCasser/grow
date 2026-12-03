# client-surfaces Specification Delta

## MODIFIED Requirements

### Requirement: Turn failure notices avoid redundant code duplication and surface readable context
`grow-runtime` and Pager SHALL format `RuntimeEvent::TurnFailed` without repeating `code` when `message` is empty or matches `code` (never rendering `[transport] transport`), mapping well-known Solaris error codes (including `invalid-stream` and `model-error`) to concise readable descriptions and extracting Solaris `v0.13.0`–`v0.16.0` structured error details — including nested `details.transport` (`source`, `status`, `bytes`, `elapsedMs`), `rate-limit` (`status`, `retryAfterMs`), `stream-idle-timeout` (`limit`, `elapsedMs`), `incomplete-stream` (`bytes`, `elapsedMs`), `invalid-stream` (`status`, `code`, or disjoint `v0.16.0` closed-enum `reason`), `model-error` (`upstream.type`, including unified `refusal`), and `context-overflow` token counts — from top-level `details` or `error.details`.

#### Scenario: Solaris transport failure renders readable explanation without duplicating code
- **WHEN** Solaris emits `turn_failed` with `code = "transport"`, `message = "transport"`, and `details = { "transport": { "source": "stream-read-exception", "elapsedMs": 6120, "bytes": 4820 } }`
- **THEN** `grow-runtime` and Pager render `[transport] stream-read-exception, 4820 B, 6.1s` (and fall back to `[transport] Upstream connection interrupted` when no structured details exist), never repeating `transport` verbatim as `[transport] transport`

#### Scenario: Rate-limit and idle-timeout structured details surface cleanly
- **WHEN** Solaris emits `turn_failed` with `code = "rate-limit"` and `details = { "status": 429, "retryAfterMs": 2000 }`, or `code = "stream-idle-timeout"` with `details = { "limit": 60000, "elapsedMs": 60012 }`
- **THEN** the formatted failure message surfaces the structured fields (`HTTP 429, retry after 2s` and `limit 60s, 60.0s`) alongside the error code

#### Scenario: Solaris v0.16.0 invalid-stream reason and model-error refusal surface cleanly
- **WHEN** Solaris `v0.16.0` emits `turn_failed` with `code = "invalid-stream"` and `details = { "reason": "conflicting-tool-identity" }` (or `empty-tool-stop`), or `code = "model-error"` with `details = { "upstream": { "type": "refusal" } }`
- **THEN** `grow-runtime` and Pager render `[invalid-stream] conflicting-tool-identity` (falling back to `[invalid-stream] Upstream returned an invalid model stream` when bare) and `[model-error] refusal`
