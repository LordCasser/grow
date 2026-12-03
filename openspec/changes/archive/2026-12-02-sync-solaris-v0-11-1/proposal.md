# Proposal: Sync Solaris Agent SDK to v0.11.1

## Why
1. Switching to `orchestrator` (or `plan`, dynamic MCP injection, or real multi-step tool calling) on DeepSeek `openai-responses` (`deepseek-v4-flash` thinking mode) failed with HTTP 400 `[invalid-request]` due to missing `reasoning_text` replay and unprojected synthetic `function_call` items in `solaris-agent` v0.11.0. Upstream `solaris-agent` v0.11.1 (`fa523099`) resolves all of these cleanly at the wire layer with zero breaking API changes.
2. Live cold-reopen verification of a v0.11.0 session revealed a bug in `grow-runtime::controller::open_or_create_volume`: it checked nonexistent JSON pointer `/implementation/drifted` instead of Solaris's `/implementation/compatible == false`, causing auto-`rebind` on reopen after host prompt/config changes to never fire and leaving resumed sessions failing with `implementation-incompatible`.

## What Changes
- Sync `Cargo.lock` to local path dependency `solaris-agent` `0.11.1` (`fa523099`).
- Fix the reopen auto-rebind check in `crates/grow-runtime/src/controller.rs` to read `/implementation/compatible == Some(false)` and log any rebind error.
- Rebuild `grow` and verify both unit tests (`grow-runtime`) and live DeepSeek `/v1/responses` end-to-end scenarios (resuming a v0.11.0 wedged orchestrator session + fresh PTY `normal` → `orchestrator` switch + multi-step `read_file` tool call + sideband).

## Impact
- **Modified files**: `Cargo.lock`, `crates/grow-runtime/src/controller.rs`.
- **Behavioral contracts**: Unchanged (`skip_specs: true` — restores the already-intended auto-rebind behavior and adopts upstream protocol bugfix).
