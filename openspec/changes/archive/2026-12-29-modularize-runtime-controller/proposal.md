# Proposal: Modularize `grow-runtime` `RuntimeController` into Cohesive Submodules

## Why

`crates/grow-runtime/src/controller.rs` has grown to ~19.2k lines (~11.8k production lines + ~7.4k inline unit tests), mixing session lifecycle, live config/MCP/skills/hooks surface management, prompt submission and draft-queue draining, model/agent/behavior/plan/goal controls, Solaris SDK provider/profile/policy builders, live `WatchStream`/interaction/goal event drivers, and indexed history/snapshot projection in a single file. Splitting along natural domain seams improves readability, reviewability, and navigation without changing any behavior or public API.

## No-Contract-Change Rationale (`skip_specs: true`)

This is a strictly internal, pure structural refactor within `crates/grow-runtime/src/controller/`:
- Zero behavioral, protocol, state, security, or persistence changes.
- Zero public or `pub(crate)` API path/signature changes (`crate::controller::*` re-exports remain identical).
- Zero new crates or external dependencies.

## What Changes

Replace `crates/grow-runtime/src/controller.rs` with `crates/grow-runtime/src/controller/`:
- `mod.rs`: thin facade, core controller/session state structs, constructor, background services, shared metadata/usage/context helpers, and exact `pub` / `pub(crate)` re-exports.
- `surface.rs`: live config reconciliation, MCP/hooks/skills/tool overrides, and session limits.
- `session_lifecycle.rs`: session open/load/fork/rewind/close/shutdown and Solaris volume assembly (`open_or_create_volume`).
- `session_query.rs`: read-only snapshots, turn reconciliation, prompt status queries, session listing/search/rename/delete, history read entrypoints, compaction, `/btw`, `/recap`, and `/trajectory`.
- `prompts.rs`: prompt submission, cancellation/withdrawal, draft-queue editing/draining/steering, local bash turns, and background/scheduled task controls.
- `controls.rs`: model/agent/behavior switching, permission mode, HITL interaction resolution, and Plan/Goal state controls.
- `runtime_policies.rs`: Solaris provider/profile synthesis, binding fallback, model error policy, spawn metadata resolver, and stop/goal settle gates.
- `watch_projector.rs`: `WatchStream`, interaction, goal command, and scheduler drivers plus tool/error/task-board projection.
- `history.rs`: `IndexedHistoryReader`, paginated transcript reads, cancelled partial output interleaving, rewind points, timeline catalog, subagent metadata, and snapshot construction.
- `tests.rs`: inline `#[cfg(test)] mod tests` extracted verbatim.
