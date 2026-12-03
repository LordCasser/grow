# model-sampling Specification Delta

## MODIFIED Requirements

### Requirement: Canonical five-dimensional usage accounting from Solaris engine
Grow SHALL parse token and attempt usage exclusively from Solaris's canonical `Session::usage` schema (`totals.attempts`, `totals.tokens.{input, output, cacheRead, cacheWrite, reasoning, total}`, `byModel`, `byConversation`, `byPurpose`) across live prompt updates, `/usage` reports, and Goal token budgets.

#### Scenario: Live usage, Goal budget, and `/usage` breakdowns reflect real engine totals
- **WHEN** a session executes turns, sideband probes, compactions, or subagent conversations
- **THEN** `PromptUsage`, Goal token budget checks, and `SessionUsageResponse` reflect accurate non-zero totals, model call counts, per-model breakdown, per-conversation breakdown, and per-purpose (`turn`/`probe`/`sideband`/`compaction`) breakdown.
