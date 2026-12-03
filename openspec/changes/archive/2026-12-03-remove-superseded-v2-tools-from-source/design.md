# Design: remove-superseded-v2-tools-from-source

## Module Boundaries & Preserved Shared Data Types
Before removing V2 tool implementations from `crates/codegen/tools`, every workspace consumer was audited:
- **Delete completely**:
  - `implementations/use_tool/` (`UseTool`, `UseToolInput`)
  - `implementations/search_tool/` (`SearchTool`, `SearchToolInput`)
  - `implementations/context_recall.rs` (`ContextRecallImpl`)
  - `implementations/grow_build/coordination.rs` (`ListActiveSessionsTool`, `AskSessionTool`, `GetInquiryTool`)
  - `implementations/grow_build/deploy_app_stub.rs` (`AppBuilderDeployerConfig`, `DEPLOY_APP_TOOL_NAME`)
  - `implementations/grow_build/set_subagent_model/` (`SetSubagentModelTool`)
  - `implementations/grow_build/subagent/` (`ListSubagentTool`, `GetSubagentStatusTool`, `GetSubagentResultTool`, `WaitSubagentTool`)
  - `implementations/grow_build/task/` V2 coordinator & `TaskTool` files (`backend.rs`, `backend_tests.rs`, `coordinator/`, `coordinator*.rs`, `interaction.rs`, `parent_planning.rs`, `TaskTool` in `mod.rs`) — **keep** `task/types.rs` re-exported from `task/mod.rs` because `scheduler::actor` and `grow-runtime::controller` use `SubagentEvent` / `SubagentEventSender` / `SessionIdResource` / `SubagentResult` for `/loop` scheduled dispatch.
- **Trim to pure data types only (delete `Tool` impls & tool execution code)**:
  - `implementations/grow_build/todo/`: delete `read.rs`, `runtime.rs`, `TodoWriteTool`, `TodoReadTool`; retain `{TodoItem, TodoPriority, TodoStatus}` in `todo/mod.rs` for `grow-runtime`, `pager`, and `pager-minimal`.
  - `implementations/grow_build/ask_user_question/`: delete `format.rs` and `AskUserQuestionTool` from `mod.rs`; retain `types.rs` re-exports (`Question`, `QuestionOption`, `AskUserQuestionMode`, `AskUserQuestionExtResponse`, `QuestionAnnotation`, `DEFAULT_ASK_USER_QUESTION_*`) for `pager`.
  - `implementations/grow_build/load_skill.rs`: delete `LoadSkillTool`, `LoadSkillInput`, `SkillLoadSelection`, and tool execution/tests; retain `LoadSkillOutput` for `pager` transcript/test compatibility.
  - `implementations/grow_build/kill_task/`: delete `KillTaskTool` and subagent cancellation branch; keep `KillTerminalCommandTool` as the sole terminal-only kill tool.
- **Keep live shared helpers**:
  - `implementations/read_file/` (used by `grow_build/read_file` and `grow_build_hashline/read_file` for document/image/PDF detection).
  - `implementations/task_output/` (`snapshot_to_result` used by `grow_build/task_output`).

## Source-Level Presets & Zero Runtime Stripping
- `crates/codegen/agent/src/config.rs` constructs clean v3 presets directly with `KillTerminalCommandTool` named `"kill_task"` and without any V2 superseded tools.
- `crates/codegen/agent/src/builder.rs` removes `apply_coordination_tool_gates`, `AskUserQuestionTool` injection, `AppBuilderDeployerConfig`, `TASK_TOOL_NAMING`, and `SearchTool | UseTool` allowlist exemptions.
- `crates/grow-runtime/src/tools.rs` removes `sanitize_builtin_toolset_definition`, `is_superseded_builtin_tool_name`, and `TodoWriteOutput` handling, keeping only the Solaris-reserved tool name guard.
- `crates/grow-runtime/src/{presets.rs, auto_classifier.rs}` normalize terminal cancellation strictly on canonical `kill_task` (no legacy `kill_command_or_subagent` alias).
