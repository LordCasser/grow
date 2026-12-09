## ADDED Requirements

### Requirement: Grow filters and coalesces the live Solaris session watch

Grow SHALL subscribe to live events across the root and child conversations with Solaris delta coalescing enabled and SDK default queue bounds. Its subscription SHALL retain text and reasoning deltas, turn lifecycle, conversation state and binding, tool state and progress, interaction settlement, task board, usage, attempt retry, compaction and tool catalog updates. It SHALL exclude unconsumed SDK snapshot, activity and skills_changed frames. Separate pending interaction delivery and Grow session snapshots SHALL remain available.

#### Scenario: Interleaved conversation output precedes a retry or terminal event
- **WHEN** unread text or reasoning fragments accumulate for multiple conversations during streaming
- **THEN** each stream retains all its text in order, including across multi-byte characters, and a retry, usage update or turn completion for the same conversation cannot overtake its preceding text.

#### Scenario: Recover a bounded subscription
- **WHEN** the SDK terminates a subscriber with slow-observer
- **THEN** Grow opens a new subscription with the same filtering and coalescing and publishes its own fresh session snapshot to reconcile missed lifecycle updates.
