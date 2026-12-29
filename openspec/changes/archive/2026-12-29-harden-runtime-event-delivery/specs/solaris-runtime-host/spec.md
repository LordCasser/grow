## ADDED Requirements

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
