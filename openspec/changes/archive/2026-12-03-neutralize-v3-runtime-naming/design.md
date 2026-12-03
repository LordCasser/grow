# Design: neutralize-v3-runtime-naming

## Scope & Boundary

- **In scope**: Internal Rust functions, methods, constants, struct fields, and local variables inside `grow-runtime` and `pager` whose names carry V2/V3 transition-era `solaris` / `v2` / `v3` branding where a role-based neutral name is clearer.
- **Out of scope**:
  - External crate imports (`solaris_agent::*`) and Cargo manifest/lockfile declarations.
  - Intentional UI/build-time metadata (`SOLARIS_CORE_VERSION` in `pager/build.rs` and `welcome/mod.rs`) and visual theme color gradient (`solaris_base_color` in `welcome/logo.rs`).
  - Persisted JSON/wire schemas, file names (`journal.jsonl`, `.lock`), tool names, or runtime behavior (100% invariant).
  - Untracked `crates/grow-runtime/tests/e2e_solaris_runtime.rs`.

## Symbol Mapping

| Module | Old Symbol | New Neutral Symbol |
| --- | --- | --- |
| `grow-runtime::config` | `ProviderProtocol::as_solaris_type` | `ProviderProtocol::as_wire_type` |
| `grow-runtime::storage` | `SOLARIS_LOCK_FILENAME` / `SOLARIS_JOURNAL_FILENAME` | `SESSION_LOCK_FILENAME` / `SESSION_JOURNAL_FILENAME` |
| `grow-runtime::storage` | `GrowSessionMeta::from_solaris_metadata` | `GrowSessionMeta::from_session_metadata` |
| `grow-runtime::storage` | `map_solaris_storage_error` | `map_runtime_storage_error` |
| `grow-runtime::live_config` | `TriStateOverride::{to_solaris, from_solaris}` | `TriStateOverride::{to_tool_override_state, from_tool_override_state}` |
| `grow-runtime::live_config` | `solaris_mcp_tool_name` | `canonical_mcp_tool_name` |
| `grow-runtime::live_config` | `SessionOverlay::{rehydrate_from_solaris_overrides, to_solaris_overrides_patch}` | `SessionOverlay::{rehydrate_from_session_overrides, to_session_overrides_patch}` |
| `grow-runtime::presets` | `solaris_subagent_profile_id` / `solaris_skill_id` / `build_solaris_skills_surface` | `subagent_profile_id` / `canonical_skill_id` / `build_skills_surface` |
| `grow-runtime::types` | `parse_solaris_{usage_bucket, total_tokens, prompt_usage, usage_response}` | `parse_{usage_bucket, total_tokens, prompt_usage, usage_response}` |
| `grow-runtime::types` | `SessionLimitsPatch::to_solaris_json` | `SessionLimitsPatch::to_runtime_json` |
| `grow-runtime::trajectory` | `read_solaris_journal_records` | `read_session_journal_records` |
| `grow-runtime::tools` | `BuiltToolset.solaris_tools` | `BuiltToolset.registered_tools` |
| `grow-runtime::tools` | `is_v2_superseded_tool_name` / `sanitize_v3_toolset_definition` | `is_superseded_builtin_tool_name` / `sanitize_builtin_toolset_definition` |
| `grow-runtime::controller` | `SOLARIS_RESERVED_ENDPOINT_HEADERS` / `sanitize_solaris_endpoint_headers` | `RESERVED_ENDPOINT_HEADERS` / `sanitize_endpoint_headers` |
| `grow-runtime::controller` | `build_solaris_providers` / `build_solaris_profiles` | `build_runtime_providers` / `build_runtime_profiles` |
| `grow-runtime::controller` | `extract_solaris_tool_{input, output, error_text}` | `extract_tool_call_{input, output}` / `extract_tool_error_text` |
| `grow-runtime::controller` | `parse_solaris_{tool_schedule, task_board_items, context_budget}` | `parse_{tool_call_schedule, task_board_items, context_budget}` |
| `grow-runtime::controller` | `classify_solaris_tool_lifecycle` / `format_solaris_error_details` | `classify_tool_call_lifecycle` / `format_runtime_error_details` |
| `grow-runtime::controller` | `project_solaris_watch_event` / `extract_solaris_message_text` | `project_watch_event` / `extract_message_text` |
| `grow-runtime::controller` | `SOLARIS_{MESSAGES, SUMMARIES}_PAGE_CHUNK` | `{MESSAGES, SUMMARIES}_PAGE_CHUNK` |
| `pager::runtime_handler` | `solaris_v3_behavior_availability` / `parse_solaris_question_item` | `runtime_behavior_availability` / `parse_question_item` |
| `pager::transcript_projection` | `parse_solaris_trace` | `parse_session_trace` |

No backwards-compatibility aliases are retained per project policy.
