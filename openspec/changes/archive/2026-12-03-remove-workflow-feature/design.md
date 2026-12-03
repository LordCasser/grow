# Design: Remove Rhai Workflow Subsystem

## Architecture Impact
Deleting Workflow removes an entire vertical slice cleanly with zero backwards-compatibility shims:

1. **Workspace & Engine**:
   - Delete `crates/codegen/workflow/` and `.grow/workflows/deep-research.rhai` (and `.grow/workflows/`).
   - Remove `crates/codegen/workflow` from `[workspace.members]` and `rhai` from `[workspace.dependencies]` in root `Cargo.toml`.

2. **Core Types, Config, Tools & Agent**:
   - `tool-types::BehaviorId`: 4 variants (`Normal`, `Orchestrator`, `Plan`, `Goal`). Remove `Workflow` and `owns_special_runtime()`.
   - `config-types`: remove `workflows_enabled`.
   - `config::GrowPaths`: remove `workflows_dir()`.
   - `tools`: delete `implementations/grow_build/workflow/`, remove `ToolKind::Workflow`, `WORKFLOW_TOOL_NAME`, `ToolInput::Workflow`, `ToolOutput::Workflow`, `SubagentOrigin::Workflow`, `tool_meta.schema.json` `"workflow"`, and registry/taxonomy/normalization/reminder branches.
   - `agent`: remove `background_workflows_enabled`, `apply_workflow_tool_gates`, and `WorkflowTool` default registrations.

3. **Runtime (`grow-runtime`)**:
   - Delete `workflow_host.rs` and remove `workflow` dependency from `crates/grow-runtime/Cargo.toml`.
   - Remove `RuntimeEvent::{WorkflowPhase, WorkflowLog, WorkflowSettled}`.
   - Remove `BUILTIN_DEEP_RESEARCH_RHAI`, `DiscoveredWorkflow`, `discover_workflows`, `"workflow"` in `ROOT_ONLY_CONTROL_TOOLS`, `BehaviorId::Workflow` in `ALL_BEHAVIORS` / `behavior_overlay_prompt`, and `active_workflow_running` from `build_behavior_availability`.
   - Remove `active_workflow_runs`, `workflow_admitted_behavior`, `workflow_tx`, `workflow_task`, `list_workflows_for`, `execute_workflow_slash_for`, and workflow e2e tests in `controller.rs` / `tests/e2e_runtime.rs`.
   - Clean workflow references in `tools.rs`, `trust.rs`, `permission.rs`, `storage.rs`, `ui_settings.rs`.

4. **Pager & Pager-Minimal**:
   - Delete `slash/commands/workflow.rs`, `views/workflows.rs`, `scrollback/blocks/workflow.rs`, `app/agent_view/workflow_ingest.rs`, `app/agent_view/workflows_overlay.rs`.
   - Remove `CommandSource::Workflow`, `RenderBlock::Workflow`, `WorkflowRunSnapshot`, `WorkflowBlock*`, `Action::OpenWorkflows*`, `Effect::{ListWorkflows, ManageWorkflow}`, `TaskResult::WorkflowsListed` / related variants, `workflows_available`, and all workflow UI routing/rendering/export/projection/shortcut/TasksPane/Dashboard/Minimal branches.
   - Keep `workflow` / `workflows` / `workflow-run` in `removed_legacy_commands_and_aliases_are_not_registered` and drop `"workflow"` from `SHELL_RESERVED` and `CommandKind::for_builtin`.

5. **Docs & OpenSpec**:
   - Delete `docs/workflow-rhai.md` and `docs/architecture/workflow-workspace.md`, update `docs/` and `crates/codegen/pager/docs/` and `README.md`.
   - Archive change to apply REMOVED/MODIFIED/ADDED deltas, then remove the empty `openspec/specs/workflow-execution/` directory and its row in `openspec/README.md`.
