# Proposal: Harden Runtime Reliability, Sidebands, MCP/Hooks Lifecycle, and TUI Hygiene

## Why

Completing the 1.0–2.6.20 regression audit revealed eight runtime-reliability and TUI hygiene gaps across Pager exit/lag handling, compaction model wiring, sideband timeouts/watermarks, MCP tool execution, workflow journal safety, hooks lifecycle/persistence, live config hashing, and Hashline tool classification.

## What Changes

- Ensure Pager's runtime drain loop exits via `break` so local draft checkpoints and notification shutdown always run, and reconcile state + latest history page on `RecvError::Lagged` and `WatchStream` `slow-observer` reconnects.
- Wire `cfg.compaction_model` into `compact_session_for`, add wall-clock timeouts to `/btw` and `/recap` sidebands, and persist `last_recap_main_turn` across `--resume`.
- Pass effective workspace `cwd`, `ctx.cancel` cancellation, and tool IO caching into `wrap_mcp_tool`.
- Fail closed when an existing workflow journal fails to load instead of silently resetting history.
- Bound `SessionEnd` hook teardown with a timeout, scope `RuntimeHooks` mutations to `grow_home` with persistent `Add`/`Remove`, include missing config keys in `ConfigDomainHashes`, and classify `write` / `hashline_*` tools cleanly in Pager.
