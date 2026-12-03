# Tasks

- [x] 1. Prune V2 superseded/unwired tools before `AgentBuilder::build()` in `crates/grow-runtime/src/tools.rs` and replace `kill_command_or_subagent` with terminal-only `KillTerminalCommandTool` named `kill_task`.
- [x] 2. Update `scope_tool_args_to_cwd` in `crates/grow-runtime/src/tools.rs` to rewrite relative and empty `target_directory` parameters for isolated worktree subagents.
- [x] 3. Remove legacy `search_tool`/`use_tool` preservation in `crates/grow-runtime/src/presets.rs`, add `kill_task` alias mapping, and update `crates/codegen/agent/prompts/audience/subagent.md` to use `search_tools` and direct `mcp__<server>__<tool>` guidance.
- [x] 4. Classify `get_command_output` as intrinsically read-only in `crates/grow-runtime/src/permission.rs` (dropping dead V2 entries) and add `kill_task` to `auto_classifier::is_auto_fast_path_safe`.
- [x] 5. Add unit tests in `crates/grow-runtime/src/tools.rs`, `presets.rs`, and `permission.rs`; run `cargo test -p grow-runtime --lib --quiet`, `cargo test -p agent --lib --quiet`, `cargo test -p pager --lib --quiet`, `cargo build --release -p cli --bin grow`, and `openspec validate --all --strict --no-interactive`.
