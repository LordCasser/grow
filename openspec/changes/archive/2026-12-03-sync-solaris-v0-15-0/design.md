# Design: sync-solaris-v0-15-0

## Context

Grow v3 links local `../solaris-agent/rust` via workspace path dependency. Solaris Agent SDK `v0.15.0` (`main` @ `aa72bfe8`) upgrades:
- **Tool call argument fidelity**: Persists complete valid JSON up to `256 KiB` serialized inner bytes per call in `conv:<cid>:msg:<idx>.toolCalls[].arguments`, produces a deterministic `<= 8 KiB` valid JSON summary object when exceeding limits, and replaces `anthropic-messages` silent `{}` fallback with non-destructive `{"_raw": ...}` wrapping for legacy corrupted records.
- **Context-aware adaptive tool output limits**: Replaces fixed `8 KiB` `MODEL_OUTPUT_BYTES` with `floor(contextTokens * 0.10 * 4.0)` clamped to `[min(8 KiB, ceiling, window), ceiling]` (default ceiling `256 KiB`, fallback `64 KiB`, parallel batch cap `384 KiB`), with synchronized `read_artifact` / `load_skill` / `recall_context` scaling.
- **Rust API change**: `solaris_agent::ContextOptions` adds optional `tool_output_context_ratio: Option<f64>` and `max_tool_output_bytes: Option<usize>` (neither enters `implementationHash` v6).

## Decisions

1. **Zero unnecessary config surface**:
   - Grow already emits accurate `"contextTokens": m.context_window.max(1)` for every model in `build_solaris_providers`.
   - Updating `auto_compaction_context` in `build_solaris_profiles` to `ContextOptions { compaction: Some(...), ..ContextOptions::default() }` automatically enables Solaris `v0.15.0`'s adaptive 10% context-window output limits across root and all subagent profiles without inventing redundant `config.toml` knobs.
2. **End-to-end verification in `grow-runtime`**:
   - Use a deterministic mock `Protocol` inside `controller.rs` tests to drive an actual `RuntimeController` multi-turn session on Anthropic Messages protocol with:
     - a >16 KiB `write` tool call verifying intact persisted `toolCalls[].arguments`, intact next-turn Anthropic `tool_use.input` (zero `{}` fallback), and intact `read_messages_page_indexed` replay;
     - a >16 KiB tool output on a 200K-context model verifying full inline receipt delivery (zero premature `artifactRef` splitting) alongside `resolve_single_tool_output_limit` contract checks.
3. **Documentation alignment**:
   - Update `solaris-agent` version descriptions in `docs/architecture/README.md`, `docs/development.md`, `crates/grow-runtime/README.md`, and `crates/grow-runtime/src/controller.rs`.
