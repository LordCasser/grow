## MODIFIED Requirements

### Requirement: Mid-turn session controls serialize, coalesce at the idle boundary, and survive cancellation
`RuntimeController` SHALL serialize all root session control mutations (`model`, `agent`, `behavior`) per session and discard superseded out-of-order control requests carrying an older domain sequence watermark. While the root conversation (`main`) is active:
- Validated `model` / `effort` control requests SHALL stage in the latest-wins `model` slot (for `Esc` cancellation durability and explicit-effort precedence over concurrent staged agent switches) AND immediately dispatch a binding-only Solaris `directive("steer", ...)` so Solaris commits the new binding at the very next ReAct step boundary (`BoundaryCommit`) inside the same turn — or absorbs it at `idle` without launching a phantom turn when no further step executes — and `watch_projector` SHALL persist `session:meta`, clear the matching staged model slot, and emit authoritative `RuntimeEvent::ModelChanged` upon observing `conversation_binding`. If a mid-turn reversal targets the exact `(model, effort)` already live-committed in Solaris, `RuntimeController` SHALL override any earlier queued steer, clear the staged slot, and emit an authoritative `RuntimeEvent::ModelChanged` acknowledgement.
- Validated `agent` and `behavior` control requests SHALL stage in latest-wins domain slots rather than queuing binding-only Solaris `followUp` directives, and SHALL NOT mutate committed `session:meta` or emit authoritative `*Changed` events until applied at `idle`.
When `main` transitions to `idle` (after normal completion, failure, or `cancel`) — and before draining `DraftQueue`, evaluating `Goal` continuation, or submitting a subsequent prompt — Grow SHALL flush and coalesce any remaining unapplied staged updates into one atomic idle `followUp` binding directive without starting an empty turn, preserving an explicit mid-turn model/effort choice against a concurrently staged agent's frontmatter default effort.

#### Scenario: Mid-turn model switch takes effect at the next ReAct step boundary inside the same turn
- **WHEN** the root conversation is executing a multi-step tool turn on model `A` and the user switches to model `B` (with optional effort) before step 1 finishes
- **THEN** Solaris applies `B` via `steer` at `BoundaryCommit` before step 2's LLM call inside the same turn, `watch_projector` persists `session:meta` and emits `RuntimeEvent::ModelChanged` for `B`, step 2 executes on `B`, and no phantom turn is launched when the turn settles.

#### Scenario: Mid-turn model and agent switches coalesce without phantom turns
- **WHEN** the root conversation is actively executing a single-step turn and the user issues both `/agent <primary>` and `/model <target> [effort]`
- **THEN** both requests validate immediately against effective state without launching extra LLM turns; once the active turn reaches `idle`, both the explicit model/effort and the staged agent are committed without agent frontmatter effort clobbering the explicit effort, `session:meta` persists both, `AgentChanged` and `ModelChanged` are emitted, and the turn count remains unchanged until the next user prompt.

#### Scenario: Cancelling a running turn preserves staged mid-turn controls
- **WHEN** the user requests a model, agent, or behavior switch during an active turn and then cancels the turn (`Esc` / `cancel_turn`)
- **THEN** any unapplied staged control survives cancellation, commits to Solaris `activeBinding` when `main` settles to `idle`, and keeps `session:meta`, Solaris `activeBinding`, and subsequent LLM attempts synchronized.

#### Scenario: Concurrent agent switch cannot bypass Orchestrator lock or overwrite newer model effort
- **WHEN** `/behavior orchestrator` is active or staged concurrently with `/agent <other>`, or an older out-of-order model control task arrives after a newer sequence watermark
- **THEN** the foreground agent switch is rejected under the per-session control mutex while Orchestrator is active or staged, and the older out-of-order control request is discarded as superseded without reverting committed state.
