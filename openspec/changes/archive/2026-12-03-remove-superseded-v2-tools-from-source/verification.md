# Verification: remove-superseded-v2-tools-from-source

## Commands & Results

1. `cargo check -p tools --lib --tests && cargo check -p agent --lib --tests && cargo check -p grow-runtime --all-targets && cargo check -p cli --bin grow`
   - Result: **0 errors, 0 warnings**.
2. `cargo test -p tools --lib --quiet`
   - Result: **2,084 passed; 0 failed; 7 ignored**.
3. `cargo test -p agent --lib --quiet`
   - Result: **323 passed; 0 failed**.
4. `cargo test -p grow-runtime --quiet`
   - Result: unit tests **100 passed; 0 failed**; `tests/e2e_runtime.rs` **18 passed; 0 failed**.
5. `cargo test -p pager-minimal --lib -- --test-threads=1 --quiet`
   - Result: **105 passed; 0 failed**.
6. `cargo test -p pager --lib --quiet`
   - Result: **6,684 passed; 0 failed; 7 ignored**.
7. `openspec validate --all --strict --no-interactive`
   - Result: **19 passed, 0 failed**.

## Summary of Changes Verified

- Deleted dead V2 tool implementations from `crates/codegen/tools/` (`use_tool/`, `search_tool/`, `context_recall.rs`, `coordination.rs`, `deploy_app_stub.rs`, `set_subagent_model/`, `subagent/`, `todo/{read.rs, runtime.rs}`, `ask_user_question/format.rs`, and the 12 dead V2 subagent coordinator/tool files under `task/`), preserving only shared live UI/scheduler data types (`todo::{TodoItem, TodoPriority, TodoStatus}`, `ask_user_question::types`, `load_skill::LoadSkillOutput`, `task::types`) and terminal-only `KillTerminalCommandTool`.
- Cleaned `tools/src/registry/{types.rs, tool_kind_contract.rs}`, `tools/src/types/{tool_io.rs, output.rs, error.rs}`, and updated all `"kill_command_or_subagent"` fallbacks across `bash`, `monitor`, `terminal`, and `agent/prompt/template.rs` to `"kill_task"`.
- Cleaned all toolset presets and builder wiring in `crates/codegen/agent/src/{config.rs, builder.rs, agent.rs}` to emit only wired v3 native tools + `kill_task` directly from source.
- Removed `sanitize_builtin_toolset_definition`, `is_superseded_builtin_tool_name`, `TodoWriteOutput` compat, and legacy `kill_command_or_subagent` aliases from `crates/grow-runtime/src/{tools.rs, presets.rs, auto_classifier.rs}`, and synced `openspec/specs/tool-authorization/spec.md`.
