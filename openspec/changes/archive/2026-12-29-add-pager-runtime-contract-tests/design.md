# Design: In-Process Terminal-Free Pager ↔ Runtime Contract Harness

## Boundary & Visibility

`crates/codegen/pager/tests/runtime_contract_e2e.rs` compiles as an external crate against `pager`'s default feature set (without `#[cfg(test)]` or `--features test-support`). Because `app::root::{dispatch, effects}` and `app::runtime_handler` are `pub(crate)`, exposing a single `#[doc(hidden)] pub mod contract_harness` inside `pager` lets integration tests drive the real production wiring without widening visibility on internal `app/` modules or colliding with concurrent refactors in `app/mod.rs`, `app/root/mod.rs`, `runtime_handler.rs`, or `event_loop.rs`.

## Production Loop Parity

`ContractHarness` replicates the exact state-machine pipeline of `event_loop.rs` without any terminal backend, input reader thread, or presenter:

1. **Input / Action entry**:
   - `dispatch(Action)` calls `dispatch::dispatch(action, &mut app)` and runs `process_effects`.
   - `dispatch_key(KeyEvent)` calls `app.handle_input(&Event::Key(key))`, dispatches any returned `Action` / `ActionThenForward` / `ActionPair`, and drains `app.pending_effects` through `process_effects`.
2. **Effect execution (`process_effects`)**:
   - Mirrors `event_loop.rs::process_effects`: wraps prompt RPC effects through `app.checkpoint_input_intent(...)` -> `TaskResult::InputIntentCheckpointed` -> `Effect::ReadyInputIntent { send }` -> `app.transfer_local_draft_ownership(&eff)` -> `effects::execute(...)` on a `tokio::task::JoinSet<TaskResult>`.
3. **Runtime event & task pumping (`pump_once` / `pump_until`)**:
   - Uses `tokio::select!` across `tasks.join_next()` (gated by `!tasks.is_empty()`) and `runtime_rx.recv()`.
   - Completed tasks feed back via `dispatch::dispatch(Action::TaskComplete(result), &mut app)` -> `process_effects`.
   - Runtime events feed into `runtime_handler::handle_runtime_event(ev, &mut app)` -> drains `app.pending_effects` -> `process_effects`.
   - Events are also recorded for test assertions.

## Isolation & Stability

- Each `ContractHarness` creates isolated `TempDir`s for `workspace` and `grow_home`, configures `LocalDraftRuntime::with_test_root(grow_home.join("local-drafts"))` (synchronous direct store, no background thread touching `~/.grow`), uses `SlashMru::new_in_memory()`, sets `app.leader_mode = false` and `app.project_picker_disabled = true`, and primes `appearance::cache` once from default in-memory `UiConfig` so tests never read `~/.grow/config.toml`.
- Assertions inspect stable contract observables (scrollback `UserPrompt` / `AgentMessage` / `SessionEvent` blocks, `AgentState`, `QueuePane` rows, `PromptMode`, composer text, `permission_queue`, `RuntimeController::snapshot_for`, and captured mock Solaris requests) rather than internal queue-mirror fields or concrete event-channel types.

## Findings Uncovered While Exercising the Real Pipeline

1. **Prompt-suggestion sideband probe**: Completing a turn in real `AppView` triggers `Effect::FetchPromptSuggestion` -> `RuntimeController::suggest_next_prompt` -> Solaris `probe()`. Mock `Protocol` implementations driving `AppView` must intercept `"suggest one short, concrete follow-up user prompt"` alongside session-title/recap sidebands.
2. **Pre-checkpoint `TurnSubmitting` cancel race**: Cancelling immediately after `Action::SendPrompt` (before `TaskResult::InputIntentCheckpointed`) allows `Effect::CancelTurn { rewind_prompt: Some(pid) }` to overtake `SendPrompt` and fail `withdraw_prompt_for`, after which `task_result.rs` still dispatches `Effect::ReadyInputIntent` and leaves Pager in `TurnCancelling`. Reported to `@pager-queue-cleanup` (owner of `task_result.rs`) for Wave 1 resolution rather than editing outside our file boundary.
3. **Queue control reason string mismatch**: `DraftQueue::hold_for_edit` returns `"version_mismatch"` while `task_result.rs::queue_control_reason` matches `"stale_version"`. Reported to `@pager-queue-cleanup`.

