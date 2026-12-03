# Verification: clean-v3-builtin-toolset

## Commands & Results

1. `cargo test -p grow-runtime --lib --quiet` → **99 passed; 0 failed** (`2.45s`).
2. `cargo test -p agent --lib --quiet` → **339 passed; 0 failed** (`0.22s`).
3. `cargo test -p pager --lib --quiet` → **6680 passed; 0 failed; 7 ignored**.
4. `cargo build --release -p cli --bin grow` → **Succeeded** (`35.65s`).
5. `openspec validate --all --strict --no-interactive` → **Passed** (pre-archive & post-archive).

## Scenario Coverage

- V2 tool pruning (`use_tool`, `search_tool`, `context_recall`, `ask_session`, `list_active_sessions`, `get_inquiry`, `kill_command_or_subagent`, `todo_*`, `*_subagent*`) & terminal-only `kill_task` template propagation: verified in `tools::tests::build_session_toolset_precreates_session_files_dir_and_caches_call_io`.
- Agent tool allowlist/disallowed alias mapping without re-injecting `search_tool`/`use_tool`: verified in `presets::tests::agent_tools_allowlist_and_disallowed_tools_filter_registered_tools`.
- Worktree `list_dir.target_directory` scoping (`"."`, `"src"`, `""`, absolute): verified in `tools::tests::scope_tool_args_to_cwd_rewrites_list_dir_target_directory_for_worktrees`.
- `get_command_output` read-only admission & `kill_task` Auto fast-path with deny precedence: verified in `permission::tests::get_command_output_is_read_only_and_kill_task_respects_deny_and_auto_fast_path`.
