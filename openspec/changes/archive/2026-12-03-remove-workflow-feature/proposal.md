# Change: Remove Rhai Workflow Subsystem from Grow v3

## Why

Grow v3 converges multi-agent orchestration on Solaris native child conversations (`BehaviorId::Orchestrator`, `conversation_spawn` / `observe` / `ask` / `send` / `cancel`, and `BehaviorId::Goal`). Maintaining a second Rhai scripting runtime (`crates/codegen/workflow`, `rhai`, `.grow/workflows/deep-research.rhai`, `BehaviorId::Workflow`, `WorkflowTool`, `workflow_host`, and dedicated Pager workflow overlays/blocks/commands) duplicates delegation/orchestration concepts, carries substantial state-machine and UI surface area, and is no longer part of Grow v3's product direction. Removing it cleanly upholds Grow's first-principles architecture ("如非必要，勿增实体").

## What Changes

- **Workspace & Engine Removal**:
  - Delete `crates/codegen/workflow/` and remove it and the unused `rhai` dependency from root `Cargo.toml` and `Cargo.lock`.
  - Delete bundled `.grow/workflows/deep-research.rhai` (and `.grow/workflows/`).
- **Shared Types, Config, Tools & Agent Cleanup**:
  - Remove `BehaviorId::Workflow` and `BehaviorId::owns_special_runtime()` from `tool-types` (retaining `Normal`, `Orchestrator`, `Plan`, `Goal`).
  - Remove `workflows_enabled` from `config-types` and `GrowPaths::workflows_dir()` from `config`.
  - Delete `crates/codegen/tools/src/implementations/grow_build/workflow/`, `ToolKind::Workflow`, `WORKFLOW_TOOL_NAME`, `ToolInput::Workflow`, `ToolOutput::Workflow`, `SubagentOrigin::Workflow`, and `"workflow"` from `tool_meta.schema.json`.
  - Remove `background_workflows_enabled` / `apply_workflow_tool_gates` and `WorkflowTool` registrations from `crates/codegen/agent`.
- **Runtime Cleanup (`crates/grow-runtime`)**:
  - Delete `crates/grow-runtime/src/workflow_host.rs` and remove `workflow` crate dependency.
  - Remove `RuntimeEvent::WorkflowPhase`, `WorkflowLog`, `WorkflowSettled`, `DiscoveredWorkflow`, `discover_workflows`, `active_workflow_runs`, `workflow_admitted_behavior`, `workflow_tx`, `workflow_task`, `list_workflows_for`, `execute_workflow_slash_for`, and workflow trust/permission/UI-tip references.
- **Pager, Pager-Minimal, Docs & OpenSpec Cleanup**:
  - Delete Pager workflow modules (`slash/commands/workflow.rs`, `views/workflows.rs`, `scrollback/blocks/workflow.rs`, `app/agent_view/workflow_ingest.rs`, `app/agent_view/workflows_overlay.rs`).
  - Remove `CommandSource::Workflow`, `RenderBlock::Workflow`, `WorkflowRunSnapshot`, `Action::OpenWorkflows*`, `Effect::ListWorkflows` / `ManageWorkflow`, `workflows_available`, and all Tasks/Dashboard/Scrollback/Minimal workflow projections and shortcuts.
  - Delete `docs/workflow-rhai.md` and `docs/architecture/workflow-workspace.md`, clean workflow sections from user-guide and architecture docs, and retire the `workflow-execution` OpenSpec capability.
