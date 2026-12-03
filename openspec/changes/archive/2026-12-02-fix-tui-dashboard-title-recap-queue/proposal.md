# Proposal: Fix TUI Dashboard Shortcut, Live Session/Terminal Title, Duplicate Recap, and Idle Queue Wedge

## Why
Four concrete regressions/bugs surfaced during interactive TUI usage of Grow v3.0:
1. **`Ctrl+\` cannot open the Agent Dashboard**: On Unix/macOS terminals where Kitty Keyboard Protocol is not negotiated (including default iTerm2, Apple Terminal, tmux without `extended-keys`, VTE, JetBrains, SSH), `Ctrl+\` sends raw ASCII `FS` (`0x1C`), which `crossterm`'s Unix parser decodes as `KeyCode::Char('4') + CONTROL` (`Ctrl+]`, `0x1D`, decodes as `Char('5') + CONTROL`). Under macOS Chinese IME with KKP active, physical `Ctrl+\` also arrives as `Char('、') + CONTROL`. Because `KeyboardNormalizer` only canonicalizes `\u{0002}` (`Ctrl+b`), `OpenDashboard` (`key!('\\', CONTROL)`) never fires.
2. **Terminal title stuck on `"Untitled session - grow"`**: In v3.0, `RuntimeController::snapshot_from_state` returns `"Untitled session"` when `meta.title` is `None`, which `apply_snapshot_to_agent` copies verbatim into `generated_session_title`. Furthermore, `submit_prompt_for` sets `meta.title` locally without LLM session-title summarization (unlike Grow 2.0's sideband title generator) and neither `submit_prompt_for` nor `rename_session` emits a `RuntimeEvent` to update `pager`'s `generated_session_title` / terminal window title.
3. **Duplicate `◆ Recap` blocks (and unformatted markdown bullets)**: Grow 3.0's `session_recap_for` dropped Grow 2.0's authoritative agent-side recap gates (`auto` vs manual, `main_turns > last_recap_main_turn` "never twice in a row", `MIN_TURNS_FOR_AUTO_RECAP = 3`, `RECAP_MIN_IDLE_MS = 3 min`, single-flight `recap_in_flight`, and `recap_epoch` cancellation on new prompts), dropped `away_period_id` in `Effect::SendRecap`, skipped `accepts_auto_recap` / idle check on `TaskResult::RecapComplete`, and replaced Grow 2.0's concise one-sentence plain-text prompt with a 3-bullet markdown prompt rendered as raw text.
4. **Idle session permanently queues prompts (`#1 ...`, `#2 ...`) after switching Behavior (or Effort)**: `RuntimeEvent::BehaviorChanged` in `pager/src/app/runtime_handler.rs` updates `behavior_mode` without resolving `controls.behavior.in_flight` (`resolve_in_flight_behavior`), without clearing `deferred_session_mode`, and without calling `maybe_drain_queue`. Similarly, `resolve_sampling_control` rejects `effort_patch == true` (and metadata-default effort mismatches), and `BehaviorChanged` / `AgentChanged` / `ModelChanged` never drain pending queued prompts once controls settle.

## What Changes
1. **Dashboard shortcut decoding (`KeyboardNormalizer`)**:
   - Canonicalize raw `0x1C` (`\u{001c}`), `0x1D` (`\u{001d}`), Chinese IME `Ctrl+、` (`U+3001`), and legacy Unix crossterm `Ctrl+4` (`0x1C` → `Ctrl+\`) / `Ctrl+5` (`0x1D` → `Ctrl+]`) in `KeyboardNormalizer::rescue_key` (preserving macOS local VS Code `Ctrl+4` for `ToggleQueue`).
2. **Live session & terminal title pipeline (`grow-runtime` + `pager`)**:
   - Add `RuntimeEvent::SessionTitleUpdated { session_id, title, is_manual }`.
   - Avoid writing `"Untitled session"` placeholder into `agent.generated_session_title` on snapshot hydration so empty sessions display `"grow"`.
   - On the first non-empty user prompt when `!meta.manual_title` and title generation has not yet been claimed, immediately persist & emit a cleaned fallback title (`title_fallback_from_user_text`) and spawn an asynchronous tool-free Solaris sideband (`purpose = "session_title"`, `tools_mode = SidebandToolsMode::Disabled`, structured JSON `output_schema`, 30s timeout) using configured `session_title_model` (if any) or the session model; on success (if still `!meta.manual_title`), persist and emit `RuntimeEvent::SessionTitleUpdated`.
   - Also emit `RuntimeEvent::SessionTitleUpdated { is_manual: true }` on `rename_session`.
   - Handle `RuntimeEvent::SessionTitleUpdated` in `pager/src/app/runtime_handler.rs`, updating `agent.generated_session_title` (and `display_name` when `is_manual`) so `TitleManager` immediately updates the terminal window/tab title.
3. **Authoritative recap gating, deduplication & one-line formatting (`grow-runtime` + `pager`)**:
   - Upgrade `grow-runtime::sideband::run_session_recap` to use Grow 2.0's concise one-sentence plain-text recap prompt, `SidebandToolsMode::Disabled`, `purpose = "recap"`, `clean_recap_text`, and auto long-tail display suppression.
   - Add per-session recap gate state on `ActiveSessionState` (`main_turns_completed`, `last_recap_main_turn`, `recap_in_flight`, `recap_epoch`, `last_turn_completed_at_ms`), exposing `session_recap_with_options(session_id, auto) -> Result<Option<String>>` enforcing single-flight, `main_turns > 0`, and for `auto`: `main_turns > last_recap_main_turn`, `main_turns >= 3`, and `>= 3 min` since last completed turn; cancel display if `recap_epoch` advanced during generation; advance `last_recap_main_turn` on committed manual or auto recaps.
   - Propagate `away_period_id` through `Effect::SendRecap` → `TaskResult::RecapComplete`; drop stale auto recaps failing `focus_tracker.accepts_auto_recap(away_period_id)`, non-idle agent state, or adjacent duplicate auto recap.
4. **Control settlement & idle queue drain (`pager`)**:
   - In `RuntimeEvent::BehaviorChanged`, resolve `controls.behavior.in_flight` via `resolve_in_flight_behavior`, clear satisfied `deferred_session_mode`, apply deferred authoritative controls, and drain `maybe_drain_queue_and_note_peek` into `app.pending_effects`.
   - Fix `AgentSession::resolve_sampling_control` to match `effort_patch == true` and explicit `desired_effort == effort` updates.
   - Drain `maybe_drain_queue_and_note_peek` into `app.pending_effects` after `RuntimeEvent::AgentChanged`, `RuntimeEvent::ModelChanged`, and `RuntimeEvent::QueueUpdated` (when queue empties/advances), and reconcile matching in-flight behavior on snapshot hydration.

## Impact
- Crates: `crates/grow-runtime`, `crates/codegen/pager`.
- Specs updated via delta: `client-surfaces`, `input-admission`.
- No Solaris SDK edits, no config file mutations, no new user-facing entities.
