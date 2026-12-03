# Verification: unify-mcp-and-layered-tool-display

## Commands & Results

1. **Targeted new unit tests**:
   - `cargo test -p pager --lib --quiet -- mcp_tool_running_renders_calling format_child_tool_activity_formats_mcp direct_v3_mcp_tool_call_routes_to_use_tool builtin_workspace_and_system_control_tools structured_viewer_opens_for_use_tool direct_v3_mcp_atlas_renders_clean structured::tests`
   - Result: **10 passed; 0 failed** (`0.02s`).
2. **Full `pager` library unit suite**:
   - `cargo test -p pager --lib --quiet`
   - Result: **6680 passed; 0 failed; 7 ignored** (`11.29s`).
3. **OpenSpec strict validation**:
   - `openspec validate --all --strict --no-interactive` (pre-archive & post-archive).

## Scenario Coverage

- Direct `mcp__<server>__<tool>` routing (`mcp__atlas__project`), collapsed `Atlas · project  action=open, path=.`, shallow JSON structured `key: value` panel omitting `null` noise, `VerbGroupKind::McpCall`: covered by `structured::tests::*`, `use_tool::tests::direct_v3_mcp_atlas_renders_clean_collapsed_and_shallow_json_expanded`, `tracker::tests::direct_v3_mcp_tool_call_routes_to_use_tool_with_direct_args_and_mcp_verb_group`.
- `TurnStatus`, child activity, and Dashboard peek MCP labels: covered by `turn_status::tests::mcp_tool_running_renders_calling_server_dot_tool_without_run_prefix`, `runtime_handler::tests::format_child_tool_activity_formats_mcp_and_builtin_tools_cleanly`, `use_tool::tests::direct_v3_mcp_atlas_renders_clean_collapsed_and_shallow_json_expanded`.
- Built-in workspace (`list_dir`, `lsp`, `write`, `hashline_*`) and Tier 2 system-control (`plan_control`, `monitor`, `create_goal`, etc.) + `Skill` detail viewing: covered by `tracker::tests::builtin_workspace_and_system_control_tools_follow_layered_routing_and_keep_args` and `block_viewer::tests::structured_viewer_opens_for_use_tool_system_other_and_skill_blocks`.
