# Verification: `orchestrator-behavior-and-worktree-landing`

## Automated Test & Build Results

| Command | Result |
| --- | --- |
| `cargo test --offline -p tool-types --lib` | `162 passed; 0 failed` |
| `cargo test --offline -p grow-runtime --lib` | `58 passed; 0 failed` (including `presets::tests::tools_directive_emits_null_when_unnarrowed_and_list_when_narrowed`, `tools::tests::worktree_write_fence_rejects_parent_checkout_escape_and_allows_local_writes`, `worktree::tests::diff_and_apply_isolated_worktree_lands_tracked_and_untracked_changes`, `controller::tests::draft_queue_preserves_image_attachments_roundtrip`) |
| `cargo test --offline -p pager --lib -- behavior dashboard runtime_handler status_blocks permission_view tasks todo_pane headless` | `837 passed; 0 failed; 2 ignored` (including `behavior::tests::*`, `runtime_handler::tests::parse_ask_user_questions_supports_solaris_native_schema_and_variants`, `runtime_handler::tests::concurrent_ask_user_prompts_queue_and_promote_without_cancelling_first`, `permission_view::tests::permission_view_shows_pending_queue_badge_when_multiple_queued`, `tasks::tests::steer_and_cancel_subcommands_dispatch_actions`) |
| `cargo test --offline -p pager-minimal --lib` | `105 passed; 0 failed` |
| `cargo test --offline -p cli --bin grow` | `2 passed; 0 failed` |
| `cargo build --offline --bin grow` | `Finished dev profile` (exit 0) |

## Behavioral Spot Checks

1. `BehaviorId::Clarify` completely removed (`rg "BehaviorId::Clarify" crates/` → 0 matches); `BehaviorId` has exactly 5 variants (`Normal | Orchestrator | Plan | Workflow | Goal`).
2. `BehaviorId::Orchestrator`:
   - `locks_primary_agent() == true`, rejected in both `RuntimeController::switch_agent_for` and Pager `Action::SwitchAgent` / `OpenCommandPicker("agent")`.
   - `effective_tools_for_behavior` narrows domain tools strictly to read-only inspection + `worktree_land` (never passing `RESERVED_TOOL_NAMES`).
   - Built-in coordinator prompt (`render_orchestrator_system_prompt`) enumerates every delegatable subagent profile and directs explicit `conversation_observe(wait: true)` convergence + `worktree_land(diff | apply | discard)`.
3. Host-only `worktree_land` + worktree isolation:
   - Excluded from all subagent profiles; resolves authoritative `metadata.isolatedWorktree` + managed `$GROW_HOME/state/worktrees/` path; captures Stage 4 `ShadowGitCheckpoints` baseline before `apply`; preserves worktree on conflict and removes on clean `apply`/`discard`.
   - Built-in file-edit tools enforce `403 worktree-escape-denied` when `effective_cwd != base_cwd`; `build_spawn_resolver` fails closed (`500 worktree-creation-failed`) inside git repos; read-only subagents use `RetentionPolicy::Ephemeral` and root allows `max_active_children = 16` with `default_retention = None`.
4. Multi-subagent UX & fidelity:
   - `BashOutputChunk` uses real `conversation_id` via `call_conversations` map.
   - `DraftQueue` preserves `ContentPart::Image` across submit, idle drain, and interject.
   - `parse_ask_user_questions` parses Solaris native `{question, options, multiSelect}` without fabricating a fake `"Continue"` option; concurrent `AskUser` prompts queue in FIFO `question_queue` without cancelling the active question; `ToolApproval` calls `ensure_child_subagent` and displays `[1/N pending]` when multiple approvals are queued; `/tasks steer <id> <message>` and `/tasks cancel <id>` plus read-only child `TaskBoard` tree aggregation are live in `TodoPane` and `/tasks`.
