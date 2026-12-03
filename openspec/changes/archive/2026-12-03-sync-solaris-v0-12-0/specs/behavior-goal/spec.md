## MODIFIED Requirements

### Requirement: Live Goal usage accounting updates across steps and projects into TUI
`GoalState` SHALL record `created_at`, `updated_at`, baseline session usage, and live Goal-window token breakdown (`total_tokens`, `input_cache_hit_tokens`, `input_cache_miss_tokens`, `input_unclassified_tokens`, `output_tokens`) across root, child conversations, and sidebands. Runtime SHALL subscribe directly to Solaris `WatchEvent(type: "usage")` to publish updated session usage, Goal usage, and context budget on every settled LLM attempt (including multi-step turns, child turns, sidebands, and compactions) without relying on tool-completion polling, and SHALL persist Goal usage totals on `turn_completed`, `turn_failed`, `turn_cancelled`, and `compaction_settled`.

#### Scenario: Long single-turn Goal updates token and cache statistics live
- **WHEN** an active Goal executes multiple LLM steps and Solaris emits `WatchEvent(type: "usage")` for each settled attempt before `turn_completed`
- **THEN** `GoalState.usage`, `GoalState.updated_at`, `RuntimeEvent::GoalUpdated`, `RuntimeEvent::UsageUpdated`, and `RuntimeEvent::ContextUpdated` update immediately on each `usage` event instead of waiting for tool completion or `turn_completed`.

#### Scenario: Binding-only followUp directive on an idle session does not start a ghost turn
- **WHEN** Grow applies a model, effort, or behavior change to an idle session via Solaris binding-only `followUp` directive on `solaris-agent` v0.12.0
- **THEN** the session updates its active binding cleanly while remaining idle with zero ghost `TurnStarted` events.
