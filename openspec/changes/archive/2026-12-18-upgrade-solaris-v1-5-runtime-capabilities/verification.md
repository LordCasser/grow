# Verification: `upgrade-solaris-v1-5-runtime-capabilities`

## 1. Dependency & Workspace Build Verification

- Updated `Cargo.toml` (`solaris-agent = { version = "1.5.0", default-features = false, features = ["rustls-no-provider"] }`) and `Cargo.lock` (`1.3.0 -> 1.5.0`).
- `cargo check --workspace --tests`: **PASSED (exit 0)** across all workspace crates (`grow-runtime`, `pager`, `pager-minimal`, `cli`, `pager-pty-harness`, etc.) with zero warnings in `grow-runtime` or `pager`.

## 2. Regression & Adversarial Test Evidence

- `controller::tests::cancelled_streaming_turn_replays_v1_5_partial_output_without_polluting_next_llm_request`: **PASSED**
  - Verified live streaming `ReasoningDelta` + `TextDelta` followed by mid-stream `cancel_turn(false)` persists `TurnRecord.partialOutput` (`afterMessageIndex: 0`) via Solaris `v1.5.0`.
  - Verified `read_messages_page` (`Latest` and `Before` cursors) and lock-free offline `inspect_session_transcript_in` interleave the display-only partial assistant entry at its exact causal position while excluding cancelled partial output from Turn 2's outbound LLM payload.
- `controller::tests::cancelled_partial_output_pagination_enforces_empty_cursors_truncation_and_max_bytes_budget`: **PASSED**
  - Verified `non_tool.is_empty()` with cancelled `TurnPartialOutput` terminates `Before(0)` and `After(0)` with empty slices (`has_older == false`, preventing infinite scroll loops), appends `"… [partial output truncated]"` when `truncated == true`, and enforces `max_bytes` trimming *after* interleaving large `partialOutput` blocks while keeping `oldest_index` / `newest_index` aligned to real `StoredMessage` cursors.
- `transcript_projection::tests::replayed_cancelled_partial_assistant_emits_cancelled_notice_and_is_excluded_from_copy`: **PASSED**
  - Verified replayed synthetic cancelled partial assistant messages render the `"Turn cancelled"` notice row in `ScrollbackState` and are skipped by `assistant_message_text` (`/copy`).
- `controller::tests::model_error_policy_promotes_vendor_overflow_to_compact_and_surfaces_request_id`: **PASSED**
  - Verified vendor HTTP 400 context-overflow `CompactAndRetry`, `insufficient_quota` fast-fail, `(conversation_id, request_ref)` retry diagnostics, `(conversation_id, turn_id)` turn failure diagnostics, strict exclusion of `ModelErrorPurpose::Probe` / `Compaction` sideband errors from `turn_error_diags`, and explicit `clear_turn_error_diag` cleanup preventing cross-turn `request_id` leakage.
- `controller::tests::enabled_mcp_locks_tool_discovery_always_for_turn_one_kv_cache_stability`: **PASSED**
  - Verified all 3 configuration states: no MCP servers (`ToolDiscoveryMode::Auto`, `search_tools` absent), disk-disabled MCP server (`ToolDiscoveryMode::Always`, `search_tools` present so per-session `/mcp` enablement preserves Turn-1 KV cache and `implementationHash`), and disk-enabled MCP server (`ToolDiscoveryMode::Always`, `search_tools` present).
- Updated `openspec/backlog.md` to close out the `流式中断后的历史回放` cross-repository item.
