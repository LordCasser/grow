# Change: Grow v3 Multi-Session Pool, Decoupled Control Snapshot & Off-Thread Paged Session Load

## Why

Grow v3 (`grow-runtime` + `pager` on frozen `solaris-agent v0.8.0`) currently suffers from four architectural regressions in session loading and multi-view switching:

1. **Single active session slot & multi-view prompt misrouting (P0 F2)**: `RuntimeController` only keeps one `active` session and closes the parent on `/fork`; `Effect::SendPrompt` ignores `session_id`, so focusing back to a parent view sends prompts into the child's journal.
2. **Full transcript bundled into control snapshots**: `SessionRuntimeSnapshot` clones all messages and tool outputs on every load and broadcasts a second clone, while Pager projects and measures all source line widths synchronously on the UI main thread.
3. **Redundant startup I/O**: every `load_session` re-scans `PromptCatalog`, rewrites all `_skills/*.md` files unconditionally, and blocks on `SessionStart` hooks.
4. **Full-directory disk reads for subagent history**: opening a subagent view recursively reads every file in `<session_id>/` (`artifacts/`, `file-baselines/`, `_skills/`) instead of querying the live in-memory `Session`.

## What Changes

- **Multi-active-session pool & strict `session_id` routing (`grow-runtime` + `pager`)**:
  - Replace `RuntimeController.active` with a live session pool (`sessions: IndexMap<String, Arc<ActiveSessionState>>` + `focused_id`), fork quiescent open parents in-place via `parent_state.server.fork_session` without closing them, route all session-scoped commands/effects strictly by `session_id`, and wrap broadcasts in `RuntimeEventEnvelope { session_id, event }` so Pager routes every event to its exact owning `AgentView`.
- **Decoupled lightweight control snapshot & startup caching (`grow-runtime`)**:
  - Replace `SessionRuntimeSnapshot.messages` with lightweight `HistoryMeta { total_messages, total_turns, latest_index }`; cache `PromptCatalog` by `(grow_home, cwd, config/ext generation)`; make `materialize_solaris_skills_knowledge` incremental (skip unchanged files); run `SessionStart` hooks asynchronously without blocking session open.
- **Unified history paging & timeline catalog seam (`grow-runtime`)**:
  - Expose `read_messages_page(session_id, conversation_id, HistoryPageQuery, max_bytes)` and `read_timeline_catalog(session_id, conversation_id)` over live open sessions (with targeted `journal.jsonl`-only offline fallback), shared by primary `"main"` views, subagent child views, and prompt history. Built cleanly on `solaris-agent v0.8.0` and ready to switch underneath to native Solaris v0.9.0 `Session::messages_page` with zero UI rework.
- **Off-thread paged transcript projection & virtual window (`pager`)**:
  - Hydrate control state immediately on `SessionLoaded`, load `Latest` history page + timeline catalog asynchronously, build `TranscriptProjection` and `prepare_source_line_widths()` inside `spawn_blocking`, merge into `ScrollbackState` via `replace_history_prefix` (preserving `ScrollAnchor` and live tail), and load `Before`/`After`/`Around` pages on viewport boundary navigation and timeline rail jumps.

## Impact

- Affected specs: `session-timeline`, `client-surfaces`
- Affected crates: `crates/grow-runtime`, `crates/codegen/pager` (and thin caller updates in `crates/codegen/cli` / `crates/codegen/pager-minimal` if needed)
- External SDK: **zero edits** to frozen `/Users/lordcasser/workspace/projects/solaris-agent` (`v0.8.0`).
- Backlog closed: resolves **F2** (`/fork` multi-view prompt misrouting) recorded in `openspec/backlog.md`.
