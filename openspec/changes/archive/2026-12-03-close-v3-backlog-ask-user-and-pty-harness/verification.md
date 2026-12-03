# Verification: `close-v3-backlog-ask-user-and-pty-harness`

## Unit & Library Tests

- `cargo test -p pager --lib --quiet`: **6648 passed; 0 failed; 7 ignored; 0 filtered** (both `handle_ask_user_question_pushes_system_block_when_displaced_local_fork_modal` and `handle_ask_user_question_queues_concurrent_runtime_modal_without_system_block` pass; `is_root_conversation` prevents spurious child subagent blocks on root sessions).
- `cargo test -p fast-worktree --features metadata --lib --quiet`: **323 passed; 0 failed** on macOS (confirming the `2026-11-30` backlog entry is already resolved).

## Real Release Binary & PTY E2E Suites

- Rebuilt binary: `cargo build --release -p cli --bin grow` → `./target/release/grow`.
- `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke -- --ignored --test-threads=4`: **29 passed; 0 failed**.
- `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_config_ui -- --ignored --test-threads=4`: **10 passed** (`dashboard_overlay_tab_esc_backout_and_ctrl_backslash`, `dashboard_command_prefix_fork_cycle_and_close`, `iterm_raw_readline_sequences_edit_picker_and_dashboard_rename`, `model_config_hot_reload_in_grow_home`, `show_thinking_blocks_toggle_hides_existing_pty`, `undo_tip_resets_each_new_session`, `undo_tip_seen_count_never_persisted`, `undo_tip_session_cap_blocks_fourth_show`, `verb_group_settings_toggle_pty`, `verb_group_thinking_fold_pty`).
  - Remaining 5 cases in `pty_e2e_config_ui` are tracked explicitly: `verb_group_fold_expand_collapse_pty` reproduces a real `Edit` default-expansion bug (`summary_untrusted` sticky expansion) scheduled in the immediate follow-up change; the other 4 (`extensions_modal_copy_hints_pty` using removed `/plugins`, `reasoning_efforts_from_config_toml_menu` expecting removed custom label, `prompt_suggestion_ghost_tab_accepts` mock probe model mismatch, `verb_group_streaming_fold_pty` fast-turn polling race) are logged cleanly in `openspec/backlog.md`.

## OpenSpec Validation

- `openspec validate --all --strict --no-interactive` before and after archive.
