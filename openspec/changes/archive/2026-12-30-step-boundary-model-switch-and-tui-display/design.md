# Design: Step-Boundary Model Steer & Persistent TUI Control Projection

## 1. Runtime Step-Boundary Model/Effort Steer (`grow-runtime`)

### Solaris v2.0.1 Semantics Leveraged
- **Mid-turn multi-step**: `session.directive("steer", [model, effort], opts)` commits a durable `PendingDirective` and stages a `SteerEntry` on the active `ConversationTurnDriver`. At the start of the next ReAct step (`Phase 1: BoundaryCommit`), Solaris applies `apply_binding_behaviors` to `activeBinding`, marks the directive `absorbed`, emits `WatchEvent("conversation_binding")`, and runs the next model call on the new `(model, effort)` without interrupting the in-flight response or tools.
- **Last-step / single-step turn**: If no further step occurs before the turn completes, Solaris `drain_one_follow_up` absorbs the unconsumed binding-only directive (`hasMessage == false`) at `idle` and returns `DrainOutcome::AbsorbedIdle` — emitting `conversation_binding` with zero phantom turns.
- **Active-to-idle race**: If `main` transitions to `idle` between `is_root_conversation_active` and `session.directive("steer", ...)`, Solaris takes the idle branch (no message -> updates `activeBinding` immediately without starting a turn) and emits `conversation_binding`.
- **Cancel (`Esc`) survival**: If `cancel` (`reclaim_queued_inputs = true`) reclaims an unabsorbed `steer` directive before `BoundaryCommit`, `state.pending_controls.model` still holds the latest target; when `main` reaches `idle`, `flush_pending_controls_if_idle` commits any still-unapplied target via idle `followUp`.

### Invariants & Edge Cases
1. **Explicit effort precedence over concurrent staged `/agent`**:
   Add `preserve_explicit_effort: bool` to `PendingControlUpdates`. When a mid-turn `switch_model_with_watermark` runs, set `preserve_explicit_effort = true`. If `model` commits early via `BoundaryCommit` (clearing `pending_controls.model`) while a staged `agent` still waits for `idle`, `commit_control_updates_locked` checks `updates.model.is_none() && !updates.preserve_explicit_effort` before applying agent frontmatter `effort`, preventing the agent's default effort from clobbering the user's explicit choice.
2. **Idempotent / reversal switches (`A -> B -> A` before `BoundaryCommit`)**:
   Under `control_mutex`, read Solaris's live committed `(model, effort)` directly from `state.session.conversation("main").record()["activeBinding"]`. Send `directive("steer", [model, effort])` whenever a target differs from live committed OR overrides an earlier `pending_controls.model`. If Solaris's live committed binding ALREADY matches the requested `(model, effort)` (meaning `BoundaryCommit` will see `prev == next` and emit no `conversation_binding` delta), clear `pending_controls.model`, sync `state.current_model`/`current_effort`, and emit `RuntimeEvent::ModelChanged` immediately so Pager resolves cleanly.
3. **`conversation_binding` projection (`watch_projector.rs`)**:
   When `conversation_binding` arrives for `cid == "main"`:
   - Acquire `state.pending_controls` check: if `pending_controls.model == Some((next_model, next_effort))`, clear `pending_controls.model = None` (leaving `preserve_explicit_effort` intact until idle flush).
   - Update `state.current_model`, `state.current_effort`, and persist `session:meta`.
   - Emit `RuntimeEvent::ModelChanged { session_id, model_id: next_model, effort: next_effort }` AND `RuntimeEvent::ModelsUpdated` AND `RuntimeEvent::ContextUpdated` so Pager updates committed model, resolves `controls.sampling.in_flight`, and updates context window immediately.
4. **Validation failure**:
   If `directive("steer", ...)` fails (e.g. unknown model or invalid effort), do not leave the invalid target in `pending_controls.model`; return `Err`.

## 2. Persistent TUI Switch Projection (`pager` & `pager-minimal`)

1. **Single-source footer label (`AgentSession::prompt_model_label(show_provider)`)**:
   - Pre-session (`session_id.is_none()`): keeps existing `models_for_display().prompt_label(show_provider)`.
   - Bound session (`session_id.is_some()`): reads committed `(current_model, current_effort)` and optional pending `controls.sampling.in_flight` target `(target_model, target_effort, effort_patch)`.
   - Resolves target display name (honoring `show_provider`) and effective target effort.
   - If target differs from committed:
     - Same model, effort changed: `<model> (<from> → <to>)` (using `default` when one side is `None`, or `→ <to>` when committed has `None`).
     - Model changed: `<committed_label> → <target_label>`.
   - Used identically by Full TUI (`agent_view/render.rs`) and Minimal TUI (`minimal/api.rs` -> `pager-minimal/src/live.rs`).
2. **Turn status row (`AgentSession::live_status` & `control_feedback_active`)**:
   - Priority 1: `self.live_feedback` (`recap`, `compaction`, `worktree`, `doctor`).
   - Priority 2: `self.pending_control_status()` projecting active `controls.{sampling, agent, behavior}.in_flight`:
     - Sampling (when differing from committed): `model → <target> (next step)` while a turn is running, or `model → <target>` when idle/submitting.
     - Agent: `agent → <name> (next turn)` while running, or `agent → <name>`.
     - Behavior: `mode → <label> (next turn)` while running, or `mode → <label>`.
   - Automatically renders in `views/turn_status.rs` (both Full TUI and Minimal TUI) beside the running spinner + phase timer (`· model → <target> (next step)`), and drives frame animation via `control_feedback_active()`.
3. **Clear toast transitions**:
   - Mid-turn `Action::SwitchModel` / `Action::PatchEffort`: `"Model switching at next step: {label}"`.
   - `RuntimeEvent::ModelChanged`: when resolving a pending sampling control while a turn is running, display `"✓ Model switched: {committed_label}"` so the exact step-boundary commit is visibly confirmed.
