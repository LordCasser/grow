# Change: neutralize-v3-runtime-naming

## Why

During Grow's V2-to-V3 transition, internal host-orchestration adapter functions, constants, and struct fields in `grow-runtime` and `pager` were prefixed with the underlying engine crate brand (`solaris_*` / `SOLARIS_*`) or temporary migration tags (`v2_` / `v3_`) to distinguish them from legacy V2 structures (e.g. `build_solaris_providers`, `build_solaris_profiles`, `BuiltToolset.solaris_tools`, `SOLARIS_JOURNAL_FILENAME`, `solaris_v3_behavior_availability`, `parse_solaris_trace`). Now that Grow runs on a single unified runtime layer, these internal symbols should use clean, role-based, vendor-neutral names so dependency branding does not bleed across host and UI code.

This is a strictly behavior-preserving pure refactor (no behavioral, wire-protocol, storage-format, or user-visible contract changes); therefore `.openspec.yaml` sets `skip_specs: true` and introduces no delta specs.

## What Changes

- Neutralize internal adapter functions, methods, constants, and fields across `crates/grow-runtime/src/{config,storage,live_config,presets,types,trajectory,tools,controller,workflow_host}.rs` (`build_solaris_providers` -> `build_runtime_providers`, `build_solaris_profiles` -> `build_runtime_profiles`, `BuiltToolset.solaris_tools` -> `BuiltToolset.registered_tools`, `ProviderProtocol::as_solaris_type` -> `as_wire_type`, `SOLARIS_{LOCK,JOURNAL}_FILENAME` -> `SESSION_{LOCK,JOURNAL}_FILENAME`, `solaris_mcp_tool_name` -> `canonical_mcp_tool_name`, `parse_solaris_*` -> `parse_*`, `extract_solaris_*` -> `extract_*`, `project_solaris_watch_event` -> `project_watch_event`, `is_v2_superseded_tool_name` -> `is_superseded_builtin_tool_name`, `sanitize_v3_toolset_definition` -> `sanitize_builtin_toolset_definition`, etc.).
- Neutralize corresponding internal frontend symbols and call sites in `crates/codegen/pager/src/{app/runtime_handler,app/session_startup,app/root/effects/mod,transcript_projection}.rs` (`solaris_v3_behavior_availability` -> `runtime_behavior_availability`, `parse_solaris_question_item` -> `parse_question_item`, `parse_solaris_trace` -> `parse_session_trace`).
- Preserve external Cargo dependency imports (`solaris_agent`), intentional SDK version display (`SOLARIS_CORE_VERSION`), and visual palette helper (`solaris_base_color`).
- Remove the resolved naming-debt row from `openspec/backlog.md`.

## Impact

- Affected specs: None (`skip_specs: true`, pure refactor).
- Affected code: `crates/grow-runtime/src/`, `crates/codegen/pager/src/`, `openspec/backlog.md`
