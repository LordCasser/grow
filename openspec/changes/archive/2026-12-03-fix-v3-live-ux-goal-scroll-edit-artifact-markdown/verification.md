# Verification — `fix-v3-live-ux-goal-scroll-edit-artifact-markdown`

## Automated Test & Build Results

| Suite | Command | Result |
| --- | --- | --- |
| `markdown` | `cargo test -p markdown --quiet` | **505 passed, 0 failed**, 1 ignored (incl. 3 new prose path boundary & CJK punctuation regression tests) |
| `pager-render` | `cargo test -p pager-render --lib --quiet` | **1,031 passed, 0 failed**, 1 ignored (incl. `test_upsert_edit_expanded_by_default_writes_key_and_preserves_siblings`) |
| `grow-runtime` | `cargo test -p grow-runtime --lib --quiet` | **89 passed, 0 failed** (incl. `explicit_child_title_and_goal_usage_delta_behave_cleanly`, `orchestrator_goal_set_preserves_orchestrator_behavior_and_tools`, `read_artifact` payload & attribution assertions) |
| `pager` | `cargo test -p pager --lib --quiet` | **6,652 passed, 0 failed**, 7 ignored (incl. `read_artifact_renders_as_foldable_artifact_with_byte_range_and_slice_text`, `pending_edit_placeholder_without_raw_input_settles_to_configured_default`, `goal_display_state_projects_runtime_usage_and_timestamps`, `set_edit_expanded_by_default_applies_live_to_unpinned_edits_and_rolls_back`, and full 44-setting lifecycle coverage) |
| Release binary | `cargo build --release -p cli --bin grow` | Succeeded (`./target/release/grow`) |
| PTY E2E (`Edit` fold) | `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_config_ui -- --ignored verb_group_fold_expand_collapse_pty` | **1 passed, 0 failed** (7.36s; previously failed due to pending `Edit` sticking in `DisplayMode::Expanded`) |
| PTY E2E (smoke) | `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke -- --ignored --test-threads=4` | **29 passed, 0 failed** (34.89s) |

## Contract Coverage Check

1. **Markdown prose path scanning (`client-surfaces`)**: Verified via `prose_reference_tests::slash_after_inline_code_in_chinese_prose_does_not_become_link`, `single_segment_leading_slash_does_not_compact`, and `multi_segment_long_local_path_still_compacts_to_basename`.
2. **Orchestrator + Goal coexistence & live Goal stats (`behavior-goal`)**: Verified via `orchestrator_goal_set_preserves_orchestrator_behavior_and_tools`, `explicit_child_title_and_goal_usage_delta_behave_cleanly`, and `goal_display_state_projects_runtime_usage_and_timestamps`; `RuntimeEvent::UsageUpdated` updates session usage and goal totals on step completion as well as turn completion and compaction.
3. **Scrollback history paging (`client-surfaces`)**: Child fullscreen views carry `history_conversation_id` and route `HistoryPageLoaded` per conversation; scrollbar top clicks trigger boundary paging even when `after == before`; underfilled folded `Latest` pages chain older pages automatically up to the 600-message cap; `convert_raw_positions_to_transcript` reads `parts`-encoded messages.
4. **Live `edit_expanded_by_default` setting & sticky `Edit` fix (`client-surfaces`)**: Verified via `test_upsert_edit_expanded_by_default_writes_key_and_preserves_siblings`, `pending_edit_placeholder_without_raw_input_settles_to_configured_default`, `set_edit_expanded_by_default_applies_live_to_unpinned_edits_and_rolls_back`, full 44-setting registry/dispatch/reset/rollback lifecycle tests, and real PTY E2E `verb_group_fold_expand_collapse_pty`.
5. **`ReadArtifact` redesign & Async ReAct lifecycle mapping (`client-surfaces`)**: Verified via `grow-runtime` structured output + `artifactSource` attribution tests and `pager` `read_artifact_renders_as_foldable_artifact_with_byte_range_and_slice_text` (`VerbGroupKind::Artifact`, non-system row, provenance + byte range summary, expandable slice text).
6. **Child conversation title conventions & sideband summarization (`client-surfaces`)**: Verified via `explicit_child_title_and_goal_usage_delta_behave_cleanly` and `GrowSessionMeta.child_titles` persistence bounds.
