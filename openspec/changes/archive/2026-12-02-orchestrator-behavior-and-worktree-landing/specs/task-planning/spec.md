## ADDED Requirements

### Requirement: Subagent lifecycle retention and read-only tree task visibility
Grow SHALL respect per-profile retention policies (closing completed read-only `Ephemeral` subagents so child slots are not exhausted), expose explicit `steer_conversation_for` control without mutating session `foreground`, and project subagent `TaskBoard` entries into a read-only tree view alongside the root task list.

#### Scenario: Read-only subagents auto-close and subagent tasks appear in tree projection
- **WHEN** an `explore` subagent completes and a coding subagent updates its `TaskBoard`
- **THEN** the `explore` subagent closes cleanly without leaking an active child slot, and the coding subagent's tasks are visible in the read-only tree task summary while direct `steer_conversation_for` can nudge the running subagent by `conversation_id`.
