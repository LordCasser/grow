## REMOVED Requirements

### Requirement: Validated definition publishing
**Reason**: The Rhai Workflow subsystem is retired from Grow v3 in favor of native Solaris orchestration (`Orchestrator` and `Goal` behaviors).
**Migration**: Remove `crates/codegen/workflow`, `WorkflowTool`, and `workflow_host`.

### Requirement: Run source ownership
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `crates/codegen/workflow` and `workflow_host`.

### Requirement: Deterministic journal replay
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `crates/codegen/workflow` and its journal storage implementation.

### Requirement: Typed workflow outcomes
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `crates/codegen/workflow`.

### Requirement: Resume follows durable execution settlement
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `workflow_host` run lifecycle control.

### Requirement: Workflow restore retains the latest valid runs
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove workflow restore and snapshot paths.

### Requirement: Workflow listing has a bounded execution boundary
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `discover_workflows` and `list_workflows_for`.

### Requirement: Ambiguous Workflow spawn preserves recovery authority
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove workflow run launch paths.

### Requirement: Workflow seed restore reports incomplete progress
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove workflow restore paths.

### Requirement: Overlapping Workflow discovery roots have one scope
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `discover_workflows` and `.grow/workflows/` discovery.

### Requirement: Workflow child waits preserve unconfirmed finalization
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove workflow child spawning and `SubagentOrigin::Workflow`.

### Requirement: Session suspension preserves Workflow run and child bindings
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove workflow suspension and resume paths.

### Requirement: Journal fold rejects repeated completions
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `crates/codegen/workflow`.

### Requirement: Journal recovery read is durable
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `FileWorkflowJournalStorage` and `crates/codegen/workflow`.

### Requirement: Workflow settlement converges active run tracking and client projections
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `active_workflow_runs`, `RuntimeEvent::WorkflowPhase`/`WorkflowLog`/`WorkflowSettled`, and Pager `WorkflowBlock`/`WorkflowRunSnapshot`.

### Requirement: Corrupt workflow journals fail closed instead of replaying side effects
**Reason**: The Rhai Workflow subsystem is retired from Grow v3.
**Migration**: Remove `workflow_host` and `crates/codegen/workflow`.
