# Tasks: Remove Rhai Workflow Subsystem

- [x] Delete `crates/codegen/workflow/`, `.grow/workflows/`, and remove workspace/dependency entries (`rhai`, `workflow`)
- [x] Remove `BehaviorId::Workflow` (`tool-types`), `workflows_dir` (`config`), `workflows_enabled` (`config-types`), `WorkflowTool` / `ToolKind::Workflow` / `SubagentOrigin::Workflow` (`tools`), and workflow tool gating (`agent`)
- [x] Delete `crates/grow-runtime/src/workflow_host.rs` and remove all workflow state, events, slash handlers, discovery, and tests from `grow-runtime`
- [x] Delete Pager workflow modules (`slash/commands/workflow.rs`, `views/workflows.rs`, `scrollback/blocks/workflow.rs`, `app/agent_view/workflow_ingest.rs`, `app/agent_view/workflows_overlay.rs`) and clean all references in `pager` and `pager-minimal`
- [x] Delete workflow docs (`docs/workflow-rhai.md`, `docs/architecture/workflow-workspace.md`) and clean user-guide / architecture / README docs
- [x] Run full workspace checks (`cargo check --workspace --all-targets`), unit tests (`grow-runtime`, `tools`, `agent`, `pager`, `pager-minimal`), and `openspec validate --all --strict --no-interactive`; record `verification.md`, archive change, remove empty `openspec/specs/workflow-execution/`, re-validate, and rebuild `target/release/grow`
