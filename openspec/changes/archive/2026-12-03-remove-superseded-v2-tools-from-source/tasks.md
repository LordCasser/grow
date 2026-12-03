# Tasks: remove-superseded-v2-tools-from-source

- [x] 1. Delete dead V2 tool modules and trim `todo`/`ask_user_question`/`load_skill`/`task`/`kill_task` to pure live data/terminal implementations in `crates/codegen/tools/`, cleaning `registry/{types.rs, tool_kind_contract.rs}`, `types/{tool_io.rs, output.rs, error.rs}`, and updating `"kill_command_or_subagent"` fallbacks to `"kill_task"`.
- [x] 2. Clean all toolset presets, builder wiring, prompt template, and tests in `crates/codegen/agent/src/{config.rs, builder.rs, agent.rs, prompt/template.rs}` to emit only wired v3 native tools + `kill_task`.
- [x] 3. Remove `sanitize_builtin_toolset_definition`, `is_superseded_builtin_tool_name`, `TodoWriteOutput` compat, and legacy `kill_command_or_subagent` aliases from `crates/grow-runtime/src/{tools.rs, presets.rs, auto_classifier.rs}`.
- [x] 4. Run tests across `tools`, `agent`, `grow-runtime`, `pager`, `pager-minimal`, `cli` check, and `openspec validate --all --strict --no-interactive`; write `verification.md` and archive change.
