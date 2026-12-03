# Tasks

- [x] 1. Add shared structured tool formatting helpers (`crates/codegen/pager/src/scrollback/blocks/tool/structured.rs`) for argument extraction, inline collapsed summaries, path shortening, structured input rows, and shallow-JSON / bounded output panel rendering.
- [x] 2. Upgrade `UseToolCallBlock` (`use_tool.rs`) for direct `mcp__<server>__<tool>` parsing (`Server · tool`), collapsed inline argument preview, structured expanded input/output panels, preamble, `copy_meta`, and Dashboard `peek_label`.
- [x] 3. Upgrade `OtherToolCallBlock` (`other.rs`) with `input_args`, structured expanded input/output rendering (preserving advisory, communication, and Q&A paths), preamble, and `searchable_text` inclusion.
- [x] 4. Unify tool routing and parameter extraction in `acp/tracker.rs`, `transcript_projection.rs`, `app/runtime_handler.rs`, and `scrollback/block.rs`:
  - Route `mcp__<server>__<tool>` to `UseToolCallBlock` with direct `raw_input` and JSON `raw_output` support.
  - Fix `list_dir`, `lsp`, `write`/`write_file`, and `hashline_*` live/replay parity.
  - Add Tier 2 system-control projections (`plan_control`, `create_goal`, `get_goal`, `workflow` non-run, `monitor`, `list_active_sessions`, `submit_turn_output`) and preserve `input_args` across Tier 2 & generic fallback rows, keeping `is_plan_control_tool` compatible.
- [x] 5. Upgrade `BlockViewerPane` (`views/block_viewer.rs`) for `UseTool`, structured non-communication `Other`, and `Skill` detail viewing (`Enter`), and polish MCP/Tier 2 formatting in `views/turn_status.rs`, `app/runtime_handler.rs`, and `views/dashboard/peek.rs`.
- [x] 6. Add comprehensive unit tests covering MCP live/replay routing, shallow-JSON/long output rendering, built-in workspace/system-control projections, `BlockViewerPane::for_entry`, `TurnStatus`, child activity, and Dashboard peek; run `cargo test -p pager --lib --quiet` and `openspec validate --all --strict --no-interactive`.
