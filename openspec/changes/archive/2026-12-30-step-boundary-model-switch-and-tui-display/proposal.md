# Proposal: Step-Boundary Mid-Turn Model Switch and Persistent TUI Display

## Why

During a long multi-step agentic turn, switching models or reasoning effort currently suffers from two user-visible gaps:

1. **Switches take effect too late**: `RuntimeController::switch_model_with_watermark` unconditionally stages mid-turn model/effort updates in `pending_controls` and waits until the entire root turn reaches `idle`. In a multi-step tool loop, all remaining steps keep running on the old model even though Solaris v2.0.1 natively supports binding-only `directive("steer", ...)` commits at Phase 1 `BoundaryCommit` (the very next LLM step) and absorbs unconsumed binding-only directives at `idle` (`AbsorbedIdle`) without spawning phantom turns. Additionally, `watch_projector` only emitted `RuntimeEvent::ModelsUpdated` on `conversation_binding`, omitting `RuntimeEvent::ModelChanged` needed to resolve Pager's pending sampling control slot.
2. **No persistent TUI indicator while switching**: In Full TUI, mid-turn model selection only flashes a transient toast ("Model queued for next turn") that fades after a few seconds while the prompt footer stays on the old model label and the running `turn_status` row's `control_status` slot stays empty (`live_status` only reads `live_feedback`, never `controls.*.in_flight`). In Minimal mode, toasts are not rendered at all, leaving zero visible cue until the switch finally commits.

## What Changes

- **`grow-runtime` step-boundary model/effort steer**:
  - When `main` is active, `switch_model_with_watermark` still serializes under `control_mutex` + `ControlDomain::Sampling` watermark and records the target in `pending_controls.model` (preserving `Esc` cancel survival and explicit-effort precedence over concurrent staged `/agent` frontmatter), and immediately dispatches a binding-only Solaris `directive("steer", [model, effort])` so the very next ReAct step (`BoundaryCommit`) runs on the new model/effort (or absorbs cleanly at `idle` with zero phantom turns on single-step replies).
  - If the requested `(model, effort)` already matches Solaris's live committed `activeBinding` (e.g., an `A -> B -> A` reversal before `BoundaryCommit`), emit an authoritative `RuntimeEvent::ModelChanged` acknowledgement after overriding any queued steer so Pager never hangs waiting for a no-op `conversation_binding` delta.
  - When `watch_projector` observes `conversation_binding` on `main`, update `current_model`/`current_effort`/`session:meta`, clear matching `pending_controls.model`, and emit `RuntimeEvent::ModelChanged` alongside `ModelsUpdated` and `ContextUpdated`.
- **Full TUI & Minimal TUI persistent switch feedback**:
  - Add a unified `AgentSession::prompt_model_label(show_provider)` helper (reused by Full TUI prompt footer and Minimal TUI bottom info bar) that renders `<committed> → <target>` (or `<model> (<old_effort> → <new_effort>)` for effort-only switches) while a differing sampling control is pending, transitioning cleanly to `<target>` once `RuntimeEvent::ModelChanged` arrives.
  - Wire `AgentSession::live_status(width)` (and `control_feedback_active()`) to project pending controls (`model → <target> (next step)` / `agent → <name>` / `mode → <behavior>`) into the existing `turn_status` `control_status` slot in both Full TUI and Minimal TUI whenever higher-priority `live_feedback` is absent.
  - Update mid-turn toast copy to `"Model switching at next step: {label}"` and show a `"✓ Model switched: {label}"` confirmation toast when a pending mid-turn model switch commits.

## Impact

- `crates/grow-runtime/src/controller/{mod.rs, controls.rs, watch_projector.rs, tests.rs}`
- `crates/grow-runtime/tests/e2e_runtime.rs`
- `crates/codegen/pager/src/app/{session/mod.rs, runtime_handler.rs, agent_view/render.rs, root/dispatch/router.rs}`
- `crates/codegen/pager/src/minimal/api.rs` & `crates/codegen/pager-minimal/src/live.rs`
- `crates/codegen/pager/tests/runtime_contract_e2e.rs` and unit tests
- `openspec/specs/{behavior-goal,client-surfaces}/spec.md`
