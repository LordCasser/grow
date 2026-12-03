# Change: sync-solaris-v0-15-0

## Why

Grow v3 previously hit two Solaris Agent SDK `v0.14.0` runtime bottlenecks during real coding workloads:
1. `sampling.rs` hard-sliced persisted `conv:<cid>:msg:<idx>.toolCalls[].arguments` at 4,096 characters into malformed JSON, and `anthropic_messages.rs` silently downgraded invalid JSON to `{}`, causing models (e.g. `write` with >4 KB content) to see empty prior tool calls and loop on broken invocations.
2. Fixed `MODEL_OUTPUT_BYTES = 8192` aggressively externalized modest files (e.g. ~9 KB source files on 200K-context models) into `artifactRef`, forcing unnecessary `read_artifact` round-trips.

Solaris Agent SDK `v0.15.0` resolves both issues natively while keeping `SESSION_SCHEMA_VERSION = 6` and `implementationHash` v6 fully compatible.

## What Changes

- Sync workspace `Cargo.lock` to local `solaris-agent` `v0.15.0` (which also updates the build-time embedded SDK version in `pager`).
- Adapt `build_solaris_profiles` in `grow-runtime` (`ContextOptions`) to `v0.15.0` using `..ContextOptions::default()` so every root and subagent profile automatically inherits Solaris `v0.15.0` 10% `contextTokens` adaptive tool-output limits (up to `256 KiB`, `64 KiB` fallback) alongside Grow's per-model `contextTokens` declarations.
- Add focused end-to-end regression tests in `grow-runtime` verifying:
  - Large (>4 KiB, e.g. 16 KiB) `write` tool call arguments persist intact as valid JSON across multi-turn Anthropic Messages replay without `{}` degradation and replay faithfully via `read_messages_page_indexed`.
  - Modest (>8 KiB, e.g. 16 KiB) tool outputs on 200K-context models return inline without `artifactRef` externalization, matching `resolve_single_tool_output_limit`.
- Update developer & architecture docs (`docs/architecture/README.md`, `docs/development.md`, `crates/grow-runtime/README.md`) to reflect `solaris-agent` `v0.15.0`.

## Impact

- Affected specs: `model-sampling`
- Affected files: `Cargo.lock`, `crates/grow-runtime/src/controller.rs`, `docs/architecture/README.md`, `docs/development.md`, `crates/grow-runtime/README.md`
