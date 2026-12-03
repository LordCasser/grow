## ADDED Requirements

### Requirement: Authoritative control updates clear in-flight control latches and drain idle prompt queues
When Pager applies an authoritative `RuntimeEvent::BehaviorChanged`, `RuntimeEvent::AgentChanged`, `RuntimeEvent::ModelChanged`, or `RuntimeEvent::QueueUpdated`, it SHALL resolve any satisfied in-flight control slot (`controls.behavior`, `controls.agent`, `controls.sampling`, including effort-only patches and explicit effort matches) and satisfied `deferred_session_mode` admission latch, apply deferred authoritative controls, and invoke `maybe_drain_queue` so queued prompts dispatch immediately once the session is idle.

#### Scenario: Switching to Orchestrator behavior and sending prompts while idle drains immediately
- **WHEN** the user switches Behavior to `Orchestrator` and receives `RuntimeEvent::BehaviorChanged { behavior: BehaviorId::Orchestrator }`, then submits prompts while the session is idle
- **THEN** `controls.behavior.in_flight` and matching `deferred_session_mode` are cleared upon `BehaviorChanged`, and subsequent prompts drain immediately instead of remaining stuck in the local queue.

#### Scenario: Effort-only switch resolves sampling control latch and drains queued prompt
- **WHEN** the user changes reasoning effort (an `effort_patch` sampling control) and receives the matching `RuntimeEvent::ModelChanged`
- **THEN** `resolve_sampling_control` clears `controls.sampling.in_flight` and any queued prompt drains immediately while idle.
