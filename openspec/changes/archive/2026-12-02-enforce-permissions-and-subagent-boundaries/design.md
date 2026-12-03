# Design: Permission Mode Enforcement & Subagent Authorization Boundaries

## 1. Subagent Permission Mode Pipeline
- `RuntimeConfig::subagent_permission_mode: Option<PermissionMode>` parses `[subagents].permission_mode` (fallback `[subagent].permission_mode`).
- `LiveToolGateState::subagent_permission_mode: RwLock<Option<PermissionMode>>` stores the live subagent policy (updated on config hot-reload).
- In `evaluate_dynamic_approval`:
  - `let is_subagent = eval_ctx.conversation_id != "main";`
  - Effective mode for subagents is `gate.subagent_permission_mode.read().unwrap_or_else(|| *gate.permission_mode.read())`.
  - Root's `allow_all_edits_in_session` shortcut only applies when `!is_subagent`.
- In Pager (`runtime_handler.rs`), the `is_always_approve()` fast-path auto-approval is restricted strictly to `conversation_id == "main"` so child approval interactions surfaced by `grow-runtime` are never silently auto-approved by root's mode.

## 2. Clean Permission Downgrade
- `set_permission_mode_for` resets `*state.gate.allow_all_edits_in_session.write() = false` whenever `mode != PermissionMode::AlwaysApprove`.

## 3. Subagent Tool & Capability Ceiling
- Define `ROOT_ONLY_CONTROL_TOOLS`: `["worktree_land", "create_goal", "update_goal", "plan_control", "workflow", "scheduler_create", "scheduler_delete"]`.
- In `build_solaris_profiles`:
  - Retain only tools not in `ROOT_ONLY_CONTROL_TOOLS` for every subagent profile.
  - Apply `apply_cli_tool_clamps(sub_tools, cli_tools, cli_disallowed_tools)` so session-wide CLI tool restrictions constrain child conversations identically to root.
  - Only attach `ToolPoolConfig::dynamic(vec!["mcp:*"])` when `!spec.read_only && allows_dynamic_mcp`.
  - Only attach `opts.knowledge = skills_knowledge.clone()` when `spec.definition.inherit_skills != Some(false)`.
- In `evaluate_dynamic_approval`, add a defense-in-depth hard `ApprovalDecision::Deny` if `is_subagent` invokes any tool in `ROOT_ONLY_CONTROL_TOOLS`.
