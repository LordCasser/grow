# Verification: fix-tui-dashboard-title-recap-queue

## Automated Verification
1. `cargo test --offline -p grow-runtime --lib`: **69 passed, 0 failed**
   - Includes new unit & integration tests:
     - `sideband::tests::title_fallback_strips_system_reminders_and_caps_words`
     - `sideband::tests::parse_session_title_accepts_json_and_fenced_json`
     - `sideband::tests::recap_gate_enforces_manual_and_auto_invariants`
     - `sideband::tests::clean_recap_strips_prefixes_quotes_and_collapses_whitespace`
     - `sideband::tests::auto_long_tail_recap_is_suppressed`
     - `controller::tests::session_title_emits_fallback_and_async_llm_update_and_recap_gates_prevent_duplicates`
2. `cargo test --offline -p pager --lib -- input::keyboard_normalizer:: app::runtime_handler::tests:: app::root::dispatch::tests::notes:: app::root::dispatch::tests::modes:: app::root::dispatch::tests::task_result:: app::root::event_loop::tests:: notifications::title:: notifications::focus:: views::dashboard::state::tests::ctrl_backslash_only_bound_to_dashboard_navigation`: **272 passed, 0 failed**
   - Includes new regression tests:
     - `input::keyboard_normalizer::tests::legacy_ctrl_backslash_and_bracket_encodings_canonicalize`
     - `input::keyboard_normalizer::tests::reserved_ctrl_4_stays_untouched_for_local_macos_vscode`
     - `app::runtime_handler::tests::legacy_ctrl_4_and_chinese_ime_open_dashboard_via_app_handle_input`
     - `app::runtime_handler::tests::session_title_updated_drives_terminal_title_and_ignores_untitled_placeholder`
     - `app::runtime_handler::tests::behavior_changed_clears_control_latch_and_drains_idle_queue`
     - `app::runtime_handler::tests::model_changed_resolves_effort_patch_and_drains_idle_queue`
     - `app::root::dispatch::tests::notes::auto_recap_complete_drops_stale_away_period_non_idle_and_adjacent_duplicate`
3. `cargo build --offline --bin grow`: **succeeded** (`target/debug/grow` rebuilt cleanly).

## Unrelated Pre-Existing Failures Observed (Out of Scope)
- `app::root::dispatch::tests::router::handle_ask_user_question_does_not_push_system_block_when_displaced_acp_modal`: pre-existing stale assertion from earlier `AskUser` queuing change (`2026-12-02-orchestrator-behavior-and-worktree-landing`), untouched per scope discipline.
- Untracked `crates/grow-runtime/tests/e2e_solaris_runtime.rs`: pre-existing untracked file referencing removed `OverrideScopeKind::SessionMemory`, untouched.
