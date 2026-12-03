## ADDED Requirements

### Requirement: Child conversation turn completion renders one deduplicated parent-delivery footer
A child conversation phase that completes normally SHALL append at most one `SessionEvent::TurnCompleted` footer per `turn_id`, driven authoritatively by `RuntimeEvent::TurnCompleted` (and replay fallback only when no completion marker is present). Lifecycle transitions (`SubagentUpdated`, spawn-time or post-turn `ConversationPhaseChanged("idle"|"closed")`) SHALL NOT append duplicate markers or fabricate `0.0s` durations, and cancelled/killed children SHALL NOT render `TurnCompleted`. The child completion footer SHALL render with `accent_assistant` visual framing (matching `↳ Delegated from …`) and an explicit parent-delivery provenance label (`↗ Reported to <parent> · Worked for <elapsed>`, or `↗ Reported to <parent>` when duration is unknown), where `<parent>` is `"main"` for direct children and the parent's resolved semantic title for nested children, refreshing in place when a nested parent's title updates asynchronously. Root conversation `Worked for <elapsed>` footers SHALL remain unchanged.

#### Scenario: Child phase completes alongside SubagentUpdated and ConversationPhaseChanged idle
- **WHEN** a child conversation finishes a turn and receives `SubagentUpdated`, `RuntimeEvent::TurnCompleted`, and `RuntimeEvent::ConversationPhaseChanged("idle")` in any order
- **THEN** the child scrollback contains exactly one `SessionEvent::TurnCompleted` footer for that `turn_id` with non-zero honest elapsed time (or omitted elapsed if genuinely unknown), displaying `↗ Reported to main` with an `accent_assistant` rail, and returns child turn state to `Idle` so a subsequent phase starts with a fresh elapsed anchor and its own single footer

#### Scenario: Nested child reports to another child conversation whose title updates later
- **WHEN** a grandchild conversation spawned by a parent child conversation completes a phase and the parent conversation subsequently receives a sideband semantic title via `SubagentUpdated`
- **THEN** the grandchild's completion footer initially names its parent and refreshes in place to `↗ Reported to <parent semantic title>`

### Requirement: Slash `/goal` exposes `set` whenever no unfinished Goal exists
`/goal` argument completion SHALL offer `set` whenever no unfinished Goal exists (`current_goal_objective` is absent), including when the session is already in `BehaviorId::Goal`.

#### Scenario: User switches to Goal behavior and opens `/goal` completion before setting an objective
- **WHEN** `behavior_mode == BehaviorId::Goal` and `current_goal_objective` is `None`
- **THEN** `/goal` completions include `set` alongside `status`
