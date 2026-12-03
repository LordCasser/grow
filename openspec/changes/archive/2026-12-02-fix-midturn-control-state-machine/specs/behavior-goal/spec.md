## ADDED Requirements

### Requirement: Mid-turn session controls serialize, coalesce at the idle boundary, and survive cancellation
`RuntimeController` SHALL serialize all root session control mutations (`model`, `agent`, `behavior`) per session and discard superseded out-of-order control requests carrying an older domain sequence watermark. While the root conversation (`main`) is active, validated control requests SHALL be staged in latest-wins domain slots rather than queued as binding-only Solaris `followUp` directives, and SHALL NOT mutate committed `session:meta` or emit authoritative `*Changed` events until applied. When `main` transitions to `idle` (after normal completion, failure, or `cancel`) — and before draining `DraftQueue`, evaluating `Goal` continuation, or submitting a subsequent prompt — Grow SHALL flush and coalesce all staged updates into one atomic idle `followUp` binding directive without starting an empty turn.

#### Scenario: Mid-turn model and agent switches coalesce without phantom turns
- **WHEN** the root conversation is actively executing a turn and the user issues both `/agent <primary>` and `/model <target> [effort]`
- **THEN** both requests validate immediately against effective state and stage without launching extra LLM turns; once the active turn reaches `idle`, Grow applies both updates in a single idle `followUp` directive, persists `session:meta`, emits `AgentChanged` and `ModelChanged`, and keeps the turn count unchanged until the next user prompt.

#### Scenario: Cancelling a running turn preserves staged mid-turn controls
- **WHEN** the user requests a model, agent, or behavior switch during an active turn and then cancels the turn (`Esc` / `cancel_turn`)
- **THEN** the staged control survives cancellation, commits to Solaris `activeBinding` when `main` settles to `idle`, and keeps `session:meta`, Solaris `activeBinding`, and subsequent LLM attempts synchronized.

#### Scenario: Concurrent agent switch cannot bypass Orchestrator lock or overwrite newer model effort
- **WHEN** `/behavior orchestrator` is active or staged concurrently with `/agent <other>`, or an older out-of-order model control task arrives after a newer sequence watermark
- **THEN** the foreground agent switch is rejected under the per-session control mutex while Orchestrator is active or staged, and the older out-of-order control request is discarded as superseded without reverting committed state.
