# Design: Fix TUI Dashboard Shortcut, Live Session/Terminal Title, Duplicate Recap, and Idle Queue Wedge

## 1. Dashboard Shortcut Normalization (`Ctrl+\` / `Ctrl+]`)
In Unix raw mode without Kitty Keyboard Protocol (including default iTerm2, Apple Terminal, tmux without `extended-keys`, VTE, JetBrains, SSH), `Ctrl+\` emits byte `0x1C` (FS) and `Ctrl+]` emits `0x1D` (GS). `crossterm`'s Unix event parser (`src/event/sys/unix/parse.rs`) deterministically maps `0x1C..=0x1F` to `KeyCode::Char('4'..='7') + CONTROL`. Additionally, macOS Chinese Pinyin IME under KKP maps the physical `\` key with `Ctrl` to `KeyCode::Char('、') + CONTROL`, and some terminal bridges forward raw C0 `\u{001c}` / `\u{001d}` without `CONTROL`.

`KeyboardNormalizer` sits at the single entry point of `AppView::handle_input_at_with_paste_provenance`, making it the canonical place to normalize terminal key encodings without duplicating bindings across contexts or breaking `ActionRegistry`'s `Ctrl+\` display contract:
- Track `reserve_ctrl_4: bool` on `KeyboardNormalizer` (true only on local macOS VS Code family where `ToggleQueue` explicitly claims `Ctrl+4`).
- In `rescue_key`:
  - `Char('\u{001c}')` (empty mods) → `Char('\\') + CONTROL`
  - `Char('\u{001d}')` (empty mods) → `Char(']') + CONTROL`
  - `Char('、')` (`CONTROL` only) → `Char('\\') + CONTROL`
  - `Char('4')` (`CONTROL` only) when `!self.reserve_ctrl_4` → `Char('\\') + CONTROL`
  - `Char('5')` (`CONTROL` only) → `Char(']') + CONTROL`

Because `ActionRegistry` bindings remain `key!('\\', CONTROL)` and `key!(']', CONTROL)`, hints (`Ctrl+\:dashboard`, `Ctrl+[/]:agents`), cheatsheet entries, and existing registry invariants stay untouched.

## 2. Live Session & Terminal Title Generation
Restore Grow 2.0's two-stage session title lifecycle over Solaris's native `ConversationHandle::sideband`:
1. **No placeholder poisoning**: `apply_snapshot_to_agent` ignores `"Untitled session"` (leaving `generated_session_title = None` until a real title exists) so idle empty sessions display `"grow"` in the terminal title and dashboard falls back cleanly.
2. **Immediate fallback + async LLM title**:
   - `ActiveSessionState` holds `title_generation_claimed: AtomicBool` (initialized `true` if `meta.manual_title` or `meta.title.is_some()` on load/resume, `false` on new untitled session).
   - On the first non-empty `submit_prompt_for` when `title_generation_claimed.swap(true, AcqRel) == false`:
     - Compute `fallback = title_fallback_from_user_text(&plain_text)` (stripping `<system-reminder>` blocks and skill markup, max 10 whitespace-separated words / 160 chars).
     - Immediately persist `meta.title = Some(fallback)` and emit `RuntimeEvent::SessionTitleUpdated { session_id, title: fallback, is_manual: false }` so the terminal tab updates right away instead of staying `"Untitled session"`.
     - Spawn a background task running `sideband::run_session_title(&session, "main", &plain_text, title_model)` via Solaris `SidebandOptions` (`purpose = "session_title"`, `tools_mode = SidebandToolsMode::Disabled`, structured `output_schema = {"session_title": string}`, 30s timeout).
     - When the LLM returns a valid concise 5–10 word title and `!state.meta.read().manual_title`, persist `meta.title = Some(generated)` and emit `RuntimeEvent::SessionTitleUpdated { session_id, title: generated, is_manual: false }`.
   - `rename_session` (online path) also emits `RuntimeEvent::SessionTitleUpdated { session_id, title, is_manual: true }`.
3. **Pager reaction**: `RuntimeEvent::SessionTitleUpdated` sets `root.generated_session_title = Some(title.clone())` (and `root.display_name = Some(title)` when `is_manual`) and returns `true`, triggering a frame redraw where `AppView::draw` calls `update_notifications` → `TitleManager::update_at` → OSC `SetTitle`.

## 3. Authoritative Recap Gating & One-Line Plain Text
Restore Grow 2.0's recap invariants without inventing any extra storage layer:
1. **Per-session recap gate state (`ActiveSessionState`)**:
   - `main_turns_completed: AtomicUsize` (initialized on load/resume by counting non-synthetic `user` messages in `"main"` via session inspector/messages, and incremented on root `"main"` `turn_completed`).
   - `last_recap_main_turn: AtomicUsize` (0 initially; advanced to `main_turns` when a manual or auto recap completes cleanly).
   - `last_turn_completed_at_ms: AtomicI64` (0 initially; updated on root `"main"` `turn_completed`, or seeded from `meta.updated_at_ms` on load if `main_turns > 0`).
   - `recap_epoch: AtomicU64` (incremented on every `submit_prompt_for` to cancel in-flight recaps when new user input arrives).
   - `recap_in_flight: AtomicBool` (RAII guard ensuring single-flight execution and guaranteed reset on every exit path).
2. **`session_recap_with_options(session_id, auto) -> Result<Option<String>>`**:
   - Snapshot `recap_epoch`, `main_turns`, `last`, `idle_ok` (`last_turn_ms != 0 && now_ms - last_turn_ms >= 180_000`).
   - Run Grow 2.0's pure `recap_gate(main_turns, last, auto, idle_ok)`:
     - `main_turns == 0` → skip (`Ok(None)`).
     - If `auto`: require `main_turns > last`, `main_turns >= 3`, and `idle_ok`.
   - Acquire `recap_in_flight` via `compare_exchange(false, true, ...)`; if busy → `Ok(None)`.
   - Run `sideband::run_session_recap` with Grow 2.0's one-sentence plain-text prompt, `purpose = "recap"`, `tools_mode = SidebandToolsMode::Disabled`, and clean output via `clean_recap_text`.
   - Before committing: if `recap_epoch` changed → drop (`Ok(None)`).
   - Advance `last_recap_main_turn = main_turns`.
   - If `auto && should_suppress_auto_recap_display(&raw, &summary)` → `Ok(None)`.
   - Return `Ok(Some(summary))`.
3. **Pager correlation (`away_period_id` + idle + dedup)**:
   - Carry `away_period_id` from `Effect::SendRecap` into `TaskResult::RecapComplete`.
   - On `TaskResult::RecapComplete { session_id, auto, away_period_id, result }`:
     - If `auto`, drop silently when `!focus_tracker.accepts_auto_recap(away_period_id)` or `!agent.session.state.is_idle()` or the trailing scrollback block is already a `SessionEvent::Recap`.
     - Only call `focus_tracker.mark_recap_shown(&session_id.0)` when a non-empty summary is actually accepted and rendered.
     - If `result` is `Ok(None)` and `!auto`, clear live feedback and show `recap_unavailable_toast(has_user_messages)`.

## 4. Authoritative Control Settlement & Idle Queue Drain
In `pager`:
1. `AgentSession::resolve_sampling_control`: accept matching `desired_model == model_id` when `*desired_effort == effort` (covering both `effort_patch == true` and explicit model switches whose wire event echoes `effort`) OR `(!*effort_patch && expected_effort == effort)`.
2. `RuntimeEvent::BehaviorChanged`:
   - `root.session.apply_behavior_direct(behavior)`
   - `root.session.tracker.set_behavior_availability(...)`
   - `root.session.resolve_in_flight_behavior(behavior, BehaviorControlResolution::Applied, None)`
   - Clear `root.session.deferred_session_mode` if `root.session.deferred_session_mode == Some(behavior)`
   - `apply_deferred_authoritative_controls(root)`
   - Drain queue via `maybe_drain_queue_and_note_peek(app, root_id)` and append effects to `app.pending_effects`.
3. `RuntimeEvent::AgentChanged` & `RuntimeEvent::ModelChanged`:
   - After resolving control and applying deferred controls, drain `maybe_drain_queue_and_note_peek(app, root_id)` into `app.pending_effects`.
4. `RuntimeEvent::QueueUpdated`:
   - After updating `shared_queue` and syncing queue pane, if `shared_queue` no longer blocks local draining, drain `maybe_drain_queue_and_note_peek(app, root_id)` into `app.pending_effects`.
5. `apply_snapshot_to_agent`:
   - Reconcile matching in-flight behavior control and matching `deferred_session_mode` with `snap.behavior` so reconnect/load hydration never leaves a stale latch.
