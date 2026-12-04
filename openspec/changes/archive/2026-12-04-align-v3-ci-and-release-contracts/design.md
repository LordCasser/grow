# Design: Align Grow v3 CI Workflows, Release Contracts, and Test Suites

## 1. Architecture & Scope Principles

Following Occam's razor and first principles, every CI workflow and release contract maps directly onto Grow v3's actual single-process crate graph (`cli` → `pager` / `pager-minimal` → `grow-runtime` → `solaris-agent`) without keeping shims for deleted v2 crates (`shell`, `chat-state`, `sampling-types`, `sampler`, `memory`, `workflow`, `grow-http`, `third_party/sqlite-vec`) or deleted v2 transport modes (`grow agent --no-leader stdio`, leader daemon).

Existing workflow filenames (`.github/workflows/{core-regression,local-coordination,windows-session-storage,openspec,release,build-one}.yml`) and `release.yml` gate job IDs (`core-regressions`, `native-coordination-regressions`, `windows-storage-regressions`, `openspec-validation`) are intentionally preserved so branch protections, commit-bound publish DAG invariants, and GitHub Actions history remain intact.

## 2. Per-Workflow & Tooling Design

### 2.1 `.github/workflows/core-regression.yml`
1. **Foundational dependency boundaries** (via `cargo metadata --locked --no-deps --format-version 1`):
   - `"grow-runtime"`: must not depend on `{"pager", "pager-minimal", "pager-render", "cli", "update"}`
   - `"pager-render"`: must not depend on `{"grow-runtime", "pager", "tools", "agent"}`
   - `"update"`: must not depend on `{"grow-runtime", "pager", "cli"}`
   - `"tools"`: must not depend on `{"grow-runtime", "pager", "agent"}`
   - `"tool-types"`: must not depend on `{"tools", "grow-runtime", "pager"}`
2. **System dependencies**: keep the exact step name `Install ripgrep for search tool tests` (required by `test_release_regression_contract.py`), install `ripgrep less` in one `apt-get` call (removing the redundant second `apt-get update` and unused `libsqlite3-dev`), and remove the deleted `Verify native vector dependency boundaries` (`third_party/sqlite-vec`) step (`rusqlite` is 100% bundled).
3. **Core & presentation unit regressions**:
   - Library tests (`cargo test --locked --lib ... -- --test-threads=4`) across active v3 library crates: `grow-runtime`, `pager`, `pager-minimal`, `pager-render`, `agent`, `tools`, `tool-types`, `tool-runtime`, `tool-protocol`, `config`, `config-types`, `client-support`, `markdown`, `hooks`, `mcp`, `sandbox`, `update`, `paths`, `version`, `diagnostics`, `tty-utils`, `test-support`, `crash-handler`, `fast-worktree`, `grow-gix-status`, `hunk-tracker`, `sqlite-journal`. (Remaining auxiliary/harness crates — `mermaid`, `mermaid-to-svg`, `dagre_rust`, `ratatui-inline`, `ratatui-textarea`, `ptyctl`, `pager-pty-harness`, `test-utils` — are omitted from the hot path to keep core gate time bounded.)
   - Binary unit tests: `cargo test --locked -p cli --bin grow -- --test-threads=4` (`cli` has only `[[bin]] name = "grow"`, no `[lib]` target).
4. **Runtime E2E, crash-handler ownership, and Settings E2E**:
   - `cargo test --locked -p grow-runtime --test e2e_runtime -- --test-threads=4`
   - `cargo test --locked -p crash-handler --test ownership -- --test-threads=1`
   - `cargo test --locked -p pager --test settings_e2e -- --test-threads=4`
5. **CLI build & verified Pager PTY regressions**:
   - Build `cargo build --locked -p cli --bin grow`.
   - Remove deleted v2 targets (`shell --test test_session_protocol_recovery`, `pager-pty-harness --lib leader::ownership_tests::*`, `leader_pty_e2e`, deleted `pty_e2e_persistence` v2 modules, and `minimal_history_resume_browser`).
   - Run exact `scripts/run_exact_cargo_test.py` selections (all fully-qualified `<mod>::<fn>`) ONLY for empirically verified passing v3 PTY tests:
     - `pager --test pty_e2e_persistence --ignored`:
       - `background_task_reaped_on_quit::background_task_reaped_on_quit`
       - `local_draft_recovers_after_quit::local_draft_recovers_after_quit`
       - `continue_resumes_session_with_history::continue_resumes_session_with_history` (after fixing `"grow · Mock"` → `"grow · test-model"`)
     - `pager --test pty_e2e_config_ui --ignored`:
       - `show_thinking_blocks_toggle_hides_existing_pty::show_thinking_blocks_toggle_hides_existing_pty`
       - `verb_group_fold_expand_collapse_pty::verb_group_fold_expand_collapse_pty`
     - `pager --test pty_e2e_shell_tools --ignored`:
       - `edit_merge_parallel_pty::edit_merge_parallel_pty`
     - `pager --test pty_e2e_scroll_selection --ignored`:
       - `read_tool_header_selection_copies_path_only_pty::read_tool_header_selection_copies_path_only_pty`
     - `pager --test pty_e2e_queue --ignored`:
       - `send_now_tip_after_mid_turn_queue::send_now_tip_after_mid_turn_queue`
       - `esc_cancels_running_turn_from_prompt_preserves_draft::esc_cancels_running_turn_from_prompt_preserves_draft`
       - `esc_cancels_running_turn_from_scrollback::esc_cancels_running_turn_from_scrollback`
     - `pager --test pty_e2e_minimal --ignored` (the 6 empirically verified passing minimal tests after removing `--no-leader`):
       - `minimal::minimal_thinking_is_visually_distinct_from_output::minimal_thinking_is_visually_distinct_from_output`
       - `minimal::minimal_transcript_opens_in_pager::minimal_transcript_opens_in_pager`
       - `minimal::minimal_new_session_keeps_history_and_resets::minimal_new_session_keeps_history_and_resets`
       - `minimal::minimal_resize_preserves_committed_scrollback::minimal_resize_preserves_committed_scrollback`
       - `minimal::minimal_esc_cancels_running_turn::minimal_esc_cancels_running_turn`
       - `minimal::minimal_transcript_pager_restore_no_artifacts::minimal_transcript_pager_restore_no_artifacts`
     - `pager --test pty_e2e_smoke --ignored`: representative verified cases (`welcome_screen::welcome_screen`, `agent_response::agent_response`, `plan_revise_empty_enter_does_not_approve::plan_revise_empty_enter_does_not_approve`, `wrap_clean_exit_stays_byte_transparent::wrap_clean_exit_stays_byte_transparent`).
   - Unmigrated v2 PTY harness tests (`plan_approval_resume`, `prompt_history_durable_quit`, `resize_preserves_scroll_position`, `queued_bash_promotion_renders_output_pty`, `minimal_parked_plan_commits_to_scrollback`, `minimal_parked_plan_survives_quit`, `minimal_ctrl_d_confirms_and_quits`) are recorded in `openspec/backlog.md`.

### 2.2 `scripts/test_cli_smoke.py` + `.github/workflows/local-coordination.yml` + `.github/workflows/build-one.yml`
1. **New hermetic stdlib-only `scripts/test_cli_smoke.py --binary <path>`**:
   - Isolated `GROW_HOME` and fresh git workspace (`git init -q`).
   - UTF-8 subprocess handling (`encoding="utf-8", errors="strict"`, `PYTHONUTF8=1`) for Windows PowerShell/OEM code-page safety; clear `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY` (both cases) and set both `NO_PROXY` and `no_proxy` to `127.0.0.1,localhost`; set `GROW_DISABLE_AUTOUPDATER=1`.
   - Seed `config.toml` with explicit `[provider.mock]` `api_backend = "chat_completions"`, `[provider.mock.options]` `base_url = "http://127.0.0.1:<port>/v1"`, `api_key = "smoke-test-key"`, `[provider.mock.models.test-model]` `name = "test-model"`, `context_window = 128000`, and `[models]` `default = "mock/test-model"`.
   - Loopback `ThreadingHTTPServer` implementing OpenAI Chat Completions SSE (`/v1/chat/completions`, emitting `usage: {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}` on every response) with **strict role-aware routing** (preventing history-collision misrouting):
     1. **Tool-free sideband probes** (`not body.get("tools")`):
        - Prompt contains `"generating the session title"` → return strict JSON `'{"session_title":"Smoke Title"}'`.
        - Prompt contains `"Summarize the delegated coding task"` → return strict JSON `'{"task_title":"Smoke child task"}'`.
        - Otherwise return `"SIDEBAND_OK"`.
     2. **Message-role inspection** (`user_texts = [text of m for m in messages if m["role"] == "user"]`, `tool_texts = [text of m for m in messages if m["role"] == "tool"]`):
        - **Parent Turn 2 (`--resume`)** — checked *before* Turn 1 because replayed history contains both prompts: if any `user_texts` contains `"SMOKE_PARENT_RESUME"`, assert `"PARENT_TURN1_DONE"` is present in prior `assistant` messages and return `"PARENT_TURN2_DONE"`.
        - **Child conversation**: if any `user_texts` contains `"SMOKE_CHILD_TASK"` AND no `user_texts` contains `"SMOKE_PARENT_TURN1"`, return `"CHILD_DONE_SENTINEL"`.
        - **Parent Turn 1**: if any `user_texts` contains `"SMOKE_PARENT_TURN1"`:
          - Step 1 (no `tool_texts` contains `"MARKER_CONTENT_V3"`): call `read_file` with exact schema `{"target_file": "smoke_marker.txt"}`.
          - Step 2 (no `tool_texts` contains `"conversationId"`): call `conversation_spawn` with exact `solaris-agent v0.16.0` schema `{"profileId": "explore", "initialMessage": "Title: smoke child\nSMOKE_CHILD_TASK: verify child path"}`.
          - Step 3 (no `tool_texts` contains `"CHILD_DONE_SENTINEL"`): parse `conversationId` from the `conversation_spawn` tool result JSON and call `conversation_observe` with exact schema `{"conversationIds": [child_id], "wait": true, "timeoutMs": 15000}`.
          - Step 4: verify `"CHILD_DONE_SENTINEL"` is present in `tool_texts` and return `"PARENT_TURN1_DONE"`.
   - CLI assertions:
     1. `grow --version` (exit 0, starts with `"grow "`) and `grow version --json` (valid JSON with non-empty `currentVersion` and `channel`).
     2. `grow doctor --json` (exit 0, valid JSON with `schemaVersion == "1"`).
     3. `grow -p "SMOKE_PARENT_TURN1" --output-format json --permission-mode always-approve --trust --cwd <ws>`: exit 0, `stopReason == "end_turn"`, `text == "PARENT_TURN1_DONE"`, non-empty `sessionId`, `usage["full_input_tokens"] > 0`.
     4. `grow sessions list` (with `cwd=<ws>`): exit 0 and stdout contains the exact `sessionId` (never asserting on the detached async title probe).
     5. `grow -p "SMOKE_PARENT_RESUME" --resume <sessionId> --output-format json --permission-mode always-approve --trust --cwd <ws>`: exit 0, `stopReason == "end_turn"`, `text == "PARENT_TURN2_DONE"`, same `sessionId`.
     6. `grow export <sessionId> <export_dir>`: exit 0; verify `transcript.md`, `transcript.json`, and `subagents/<child_id>/transcript.md` exist with separate parent (`PARENT_TURN1_DONE`, `PARENT_TURN2_DONE`) and child (`CHILD_DONE_SENTINEL`) content; re-running `grow export <sessionId> <export_dir>` to the same existing directory MUST exit non-zero (proving `rename_no_replace` fails closed across Linux, macOS, and Windows).
   - Delete dead v2 ACP/shell scripts (`scripts/test_local_coordination.py`, `scripts/test_agent_messages.py`, `scripts/test_trajectory_ui.cjs`).
2. **`.github/workflows/local-coordination.yml`** (`macos-15`, `ubuntu-24.04`, `windows-2025`):
   - Run `python -m unittest discover -s scripts/tests`.
   - Preserve `if: ${{ !inputs.process_only }}` on all non-smoke steps:
     - Exact `grow-runtime --lib` tests via `scripts/run_exact_cargo_test.py`:
       - `controller::tests::live_runtime_target_closed_hint_and_conversation_close_slot_reclamation`
       - `controller::tests::single_logical_provider_uses_solaris_v0_14_per_model_overrides_and_canonical_spawn`
       - `controller::tests::permission_downgrade_clears_session_edits_and_subagent_profiles_enforce_boundaries`
       - `controller::tests::query_prompt_status_resolves_child_conversation_and_builds_subagent_metadata`
       - `controller::tests::snapshot_and_watch_project_per_conversation_task_boards_with_rev`
       - `trajectory::tests::trajectory_server_serves_solaris_jsonl_records`
     - Exact `grow-runtime --test e2e_runtime` tests via `scripts/run_exact_cargo_test.py`:
       - `e2e_subagent_spawn_metadata_and_custom_subagent_profile`
       - `e2e_multi_session_pool_inplace_fork_and_strict_session_routing`
     - `cargo test --locked -p pager --lib coordination -- --nocapture` (23 tests)
     - `cargo test --locked -p pager-minimal --lib coordination -- --nocapture` (4 tests)
     - Exact `pager --lib` export tests via `scripts/run_exact_cargo_test.py`:
       - `export_cmd::tests::tree_export_keeps_parent_and_child_conversations_separate`
       - `export_cmd::tests::directory_sync_skips_only_unsupported_directory_handles`
       - `export_cmd::tests::directory_publication_rejects_every_existing_target_kind`
       - `export_cmd::tests::export_write_failure_keeps_old_content_and_cleans_temp`
   - Build CLI binary (keeping Windows `/STACK:33554432` debug workaround) and run `python scripts/test_cli_smoke.py --binary "$binary"`.
3. **`.github/workflows/build-one.yml`**:
   - Replace `python scripts/test_local_coordination.py --binary ...` with `python scripts/test_cli_smoke.py --binary ...` in both Unix and Windows smoke steps.

### 2.3 `.github/workflows/windows-session-storage.yml`
- Update `pull_request.paths` and `push.paths` identically to:
  - `.github/workflows/windows-session-storage.yml`
  - `scripts/fetch-cargo-deps.sh`
  - `scripts/run_exact_cargo_test.py`
  - `scripts/tests/**`
  - `crates/grow-runtime/src/storage.rs`
  - `crates/grow-runtime/tests/e2e_runtime.rs`
  - `crates/codegen/pager/Cargo.toml`
  - `crates/codegen/pager/src/local_drafts.rs`
  - `crates/codegen/pager/src/export_cmd.rs`
  - `crates/codegen/pager/src/transcript_projection.rs`
  - `crates/codegen/config/src/fs_atomic.rs`
  - `crates/codegen/config/src/paths.rs`
  - `crates/codegen/paths/**`
  - `Cargo.toml`
  - `Cargo.lock`
  - `.cargo/**`
- Run `python -m unittest discover -s scripts/tests` plus these 14 exact, Windows-safe Cargo test selections (excluding Unix unlink-while-open `quarantine_leaves_a_replacement_entry_after_validating_open_source` and `#[cfg(unix)]` tests):
  1. `--package grow-runtime --lib storage::tests::per_session_dir_metadata_search_rename_trace_and_locked_delete_respect_solaris_ownership`
  2. `--package grow-runtime --lib storage::tests::metadata_serialization_clamps_within_solaris_16kib_limit`
  3. `--package grow-runtime --lib storage::tests::shadow_git_checkpoints_rewind_multi_turn_edits_bash_and_preserve_gitignore`
  4. `--package grow-runtime --lib storage::tests::shadow_git_checkpoints_fork_shares_history_and_delete_prunes_only_target_session`
  5. `--package grow-runtime --test e2e_runtime e2e_per_session_dir_concurrent_sessions_historical_fork_and_atomic_delete`
  6. `--package pager --lib local_drafts::tests::store_round_trips_and_isolates_keys`
  7. `--package pager --lib local_drafts::tests::quarantine_rename_never_replaces_an_existing_entry`
  8. `--package pager --lib local_drafts::tests::cwd_record_is_atomically_rekeyed_to_session`
  9. `--package pager --lib export_cmd::tests::directory_publication_rejects_every_existing_target_kind`
  10. `--package pager --lib export_cmd::tests::directory_sync_skips_only_unsupported_directory_handles`
  11. `--package config --lib fs_atomic::tests::collision_preserves_unowned_temp_and_destination`
  12. `--package config --lib fs_atomic::tests::publication_failure_removes_only_created_temp`
  13. `--package config --lib fs_atomic::tests::public_writer_replaces_complete_state_with_requested_mode`
  14. `--package config --lib fs_atomic::tests::config_file_lock_serializes_concurrent_writers`

### 2.4 `.github/workflows/release.yml`, `scripts/validate-release.sh`, `scripts/build-ohos.sh`, `scripts/tests/test_release_regression_contract.py`, `docs/development.md`
- Replace `crates/codegen/shell/changelogs/${version}.md` with `changelogs/${version}.md` in `.github/workflows/release.yml` (both `create` and `edit`) and `scripts/validate-release.sh`.
- Add `--offline` to `cargo metadata` in `scripts/validate-release.sh:49`; extend syntax checks to cover `scripts/fetch-cargo-deps.sh` and all `.github/workflows/*.yml`.
- Clean stale `aws-lc-sys`/`third_party/nix-ohos` comments and output message in `scripts/build-ohos.sh` (`:19`, `:23-25`, `:309-311`); fix `docs/development.md` (`:17` remove deleted `crates/codegen/memory`, `:35` `cargo test -p cli --bin grow`, `:45` `$GROW_HOME/state/sessions/<sid>/journal.jsonl`).
- Expand `scripts/tests/test_release_regression_contract.py` to enforce:
  1. All existing publish DAG / fail-closed / cancellation / commit-binding / ripgrep / Windows-trigger tests.
  2. `release.yml` and `validate-release.sh` agree on `changelogs/${version}.md` and never mention `crates/codegen/shell/changelogs`.
  3. Extract `-p <pkg>` / `--package <pkg>` strictly from `cargo ...`, `cross ...`, and `run_exact_cargo_test.py ...` commands (joining folded scalars & shell line continuations; never matching `mkdir -p` or `grow -p`) across `.github/workflows/*.yml`; verify every package exists in `cargo metadata --locked --no-deps --offline --format-version 1` AND every package passed to `cargo test ... --lib` or `run_exact_cargo_test.py ... --lib` actually declares a `lib` target.
  4. Zero stale references to deleted v2 crates/tests/scripts (`chat-state`, `sampling-types`, `sampler`, `grow-http`, `sqlite-vec`, `leader_pty_e2e`, `test_session_protocol_recovery`, `test_local_coordination.py`, `crates/codegen/shell/`) across `.github/workflows/*.yml` and `scripts/validate-release.sh`.
  5. Every path filter glob in `windows-session-storage.yml` matches at least one real file in the repository.
  6. Both `build-one.yml` (Unix and Windows smoke steps) and `local-coordination.yml` invoke `scripts/test_cli_smoke.py`, and `scripts/test_cli_smoke.py` exists.
  7. Every workflow using both `Swatinem/rust-cache` and `scripts/fetch-cargo-deps.sh` retains an `if: always()` step invoking `bash scripts/fetch-cargo-deps.sh --scrub-cache`.
  8. All 6 workflow YAML files parse cleanly via PyYAML or `ruby -e 'require "yaml"; ...'` (failing closed on POSIX if neither parser is available; `skipTest` only on Windows when both are absent).

### 2.5 Targeted CI-Blocking Bug & Test Fixes
1. **`crates/codegen/pager/src/local_drafts.rs` + `crates/codegen/pager/Cargo.toml`**: fix `#[cfg(windows)] rename_no_replace` to call Win32 `MoveFileExW(src, dst, 0)` (omitting `MOVEFILE_REPLACE_EXISTING`, rejecting embedded NULs, mapping `ERROR_ALREADY_EXISTS` / `ERROR_FILE_EXISTS` to `io::ErrorKind::AlreadyExists`), adding `Win32_Foundation` and `Win32_Storage_FileSystem` to `pager`'s existing `windows-sys = "0.59"` dependency.
2. **`crates/codegen/pager-minimal/src/commit_tests.rs`**: guard all 8 `Theme::current()`-calling tests/helpers (`assert_committed_fits_entry`, `committed_block_uses_owning_session_cwd_for_tool_paths`, `committed_skill_keeps_its_resource_and_outcome_on_a_narrow_terminal`, `large_commit_is_capped_with_footer`, `small_commit_is_not_capped`, `committed_edit_keeps_diff_line_backgrounds`, `only_thinking_spends_the_accent_column`, `collapsed_thinking_commit_is_one_advertised_row`) with `pager::theme::cache::test_lock()`.
3. **`crates/codegen/pager/tests/settings_e2e.rs` & `settings_interaction_coverage/mod.rs`**: add `edit_expanded_by_default` to `ALL_SETTINGS_EXERCISED`, `assert_set_bool_action`, `registry_kind_membership_through_pr_14`, `defaults_round_trip_through_registry`, `settings_value_payload_matches_kind`, update `group_tool_verbs` order assertion (now immediately after `edit_expanded_by_default`), add keyboard + mouse e2e tests for `edit_expanded_by_default`, and update the hardcoded Bool count in `settings_interaction_coverage/mod.rs:114` from `26` to `27`.
4. **`crates/codegen/pager/tests/pty_e2e/` & `tests/scenarios/`**: remove deleted `--no-leader` from `MINIMAL_ARGS` (`common.rs`), `minimal_cli_screen_mode_does_not_persist.rs`, `minimal_slash_switches_from_fullscreen.rs`, the 3 minimal YAML scenarios, and the stale doc comment in `embedded_mode_boots_without_hanging_on_blocked_backend.rs:5`; update `continue_resumes_session_with_history.rs` from `"grow · Mock"` to `"grow · test-model"`.
5. **`crates/grow-runtime/src/{storage,controller}.rs` & `crates/codegen/pager/src/transcript_projection.rs`**: add lock-free Solaris `SessionInspector` transcript hydration (`inspect_session_transcript_in` / `inspect_session_transcript_via_server`, `blocks`-based reasoning extraction, `meta.child_titles` title fallback, `read_artifact` source enrichment) and wire `TranscriptSnapshot::capture_in` exclusively to Solaris `SessionInspector` in production builds (failing strictly closed on `NotFound`, `corrupt-session`, and `session-schema-unsupported`; restricting synthetic non-Solaris trace parsing to `#[cfg(test)]` while still rejecting corrupted/unsupported Solaris v1 journals), verified by `e2e_runtime::inspect_session_transcript_hydrates_response_ref_text_reasoning_and_tools`, `transcript_projection::tests::capture_in_fails_closed_on_corrupted_or_unsupported_solaris_v1_journals`, and `scripts/test_cli_smoke.py`.
6. **`openspec/backlog.md`**: record unmigrated v2 PTY harness tests (`plan_approval_resume`, `prompt_history_durable_quit`, `resize_preserves_scroll_position`, `queued_bash_promotion_renders_output_pty`, `minimal_parked_plan_commits_to_scrollback`, `minimal_parked_plan_survives_quit`, `minimal_ctrl_d_confirms_and_quits`) and v2 `local-coordination` spec reconciliation.
