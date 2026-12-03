# Proposal: Enforce Permissions and Subagent Capability Boundaries

## Why

Live tests and static security review found four authorization defects across root permission switches and child subagent conversations:

1. `[subagents].permission_mode` is configured in TOML and `/settings`, but never parsed by `grow-runtime` or evaluated in `evaluate_dynamic_approval`; child conversations blindly inherit root's `permission_mode`, and Pager's `runtime_handler` auto-approves child `ToolApproval` prompts whenever root is in `always-approve`.
2. Switching root permission mode down to `Ask` or `Auto` via `set_permission_mode_for` fails to clear `gate.allow_all_edits_in_session`, leaving previously granted edit shortcuts active.
3. Subagent profiles only strip `worktree_land`, leaving root-only session control tools (`create_goal`, `update_goal`, `plan_control`, `workflow`, `scheduler_create`, `scheduler_delete`) exposed and auto-allowed to child conversations, and ignoring CLI `--tools`/`--disallowed-tools` clamps.
4. Read-only subagents (`explore`) receive dynamic `mcp:*` (including mutating MCP tools) because `tools.is_empty()` and ignore `inheritSkills: false`.

## What Changes

- Parse `[subagents].permission_mode` into `RuntimeConfig` and `LiveToolGateState`, evaluate child conversations (`conversation_id != "main"`) against it (without inheriting root `allow_all_edits_in_session`), sync it on config hot-reload, and stop Pager from auto-approving non-main `ToolApproval` interactions.
- Clear `gate.allow_all_edits_in_session` whenever root permission mode transitions to `Ask` or `Auto`.
- Strip root-only mutating session control tools from subagent profiles (with defense-in-depth `ApprovalDecision::Deny` in `evaluate_dynamic_approval`), apply CLI `--tools`/`--disallowed-tools` clamps to subagent profiles, withhold dynamic `mcp:*` from `read_only` subagents, and honor `inherit_skills == false`.

## Impact

- `crates/grow-runtime/src/{config.rs, tools.rs, presets.rs, controller.rs}`
- `crates/codegen/pager/src/app/runtime_handler.rs`
