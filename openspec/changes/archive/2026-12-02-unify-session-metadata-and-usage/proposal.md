# Proposal: Unify Session Metadata on Solaris v0.11.0, Fix 5D Usage Accounting, and Close P0 Trust/Tool Narrowing Bugs

## Why
1. **Duplicate host metadata file (`meta.json`) & broken `pager` paths**: Grow persisted session metadata in `$GROW_HOME/state/session-files/<sid>/meta.json` alongside Solaris `session:meta.metadata`, creating split-brain drift, while 6 call sites in `pager` still looked for `meta.json` inside the pure engine directory `$GROW_HOME/state/sessions/<sid>/`. Solaris Agent SDK `v0.11.0` now provides `Session::update_metadata`, `Session::view()` metadata, lock-free `AgentServer::inspect_session`, and O(1) `AgentServer::list_session_summaries()`, allowing Grow to retire `meta.json` completely.
2. **Broken `session.usage()` parsing across 5 call sites**: Grow read non-existent keys (`totals.totalTokens`, `totals.inputTokens`, etc.) instead of Solaris's canonical `totals.tokens.{input, output, cacheRead, cacheWrite, reasoning, total}`, `totals.attempts`, `byModel`, `byConversation`, and `byPurpose` — causing all live Token totals, Goal budgets, and Workflow budgets to silently evaluate to `0`.
3. **Three P0/P1 defects uncovered during code audit**:
   - `presets.rs::discover_available_skills_in_home` loaded project `<cwd>/.grow/skills/` without checking `is_folder_trusted(cwd)`.
   - `controller.rs::{switch_agent_for, apply_behavior_transition}` emitted non-`null` `Directive("tools")` lists (from static `all_tool_names` lacking dynamic MCP tools) even when no tool narrowing was active, silently disabling all `mcp:*` tools after any agent/behavior switch.
   - After `/fork --worktree`, `conversation:main.metadata.cwd` still pointed to the parent repository, causing `build_spawn_resolver` and root `Stop`/`Goal` hooks to target the parent directory instead of the forked worktree.

## What Changes
1. **Stage 2B — Retire `meta.json` onto Solaris `session:meta.metadata`**:
   - Delete `GROW_SESSION_META_FILENAME`, `save_session_meta`, and `load_session_meta` (zero backward compatibility).
   - Persist compact, byte-bounded (`<= 16_384` UTF-8 bytes) session metadata exclusively in Solaris `session:meta.metadata` via `CreateSessionOptions.metadata`, `ForkSessionOptions.metadata`, and `Session::update_metadata`.
   - Route all lock-free session listing, title resolution, search, CLI resume profile lookup, project picker, trace/export projection, and session metadata reads through Solaris `list_session_summaries()` / `inspect_session().view()` / `journal.jsonl` `session:meta.metadata`.
   - Add `RuntimeController::rename_session` supporting both active pooled sessions (`Session::update_metadata`) and offline sessions (maintenance `open_session -> update_metadata -> close` respecting Solaris `.lock`).
   - Read `cwd` lock-free before `server.delete_session(id)` so shadow-git checkpoint refs are always cleaned up.
   - Make live session `cwd` authoritative for root `"main"` in `build_spawn_resolver` and root `Stop`/`Goal` settle policies.
2. **Fix & Expose 5D Usage Accounting**:
   - Introduce a single canonical Solaris usage parser (`parse_solaris_usage`) reading `totals.tokens.*`, `totals.attempts`, `byModel`, `byConversation`, and `byPurpose`; wire all 5 call sites (`read_prompt_usage`, Goal idle/get budget checks, Workflow budget/child usage).
   - Expose `by_conversation` and `by_purpose` breakdowns in `SessionUsageResponse` and render them in `/usage`.
3. **Close Trust & Tool-Narrowing P0 Bugs**:
   - Gate project-level skill discovery on `is_folder_trusted(cwd)` (and reconcile on `HooksAction::TrustProject`).
   - Send `{"type": "tools", "tools": null}` whenever no narrowing applies so dynamic `mcp:*` tools stay active across agent/behavior transitions; remove legacy `"ask_user_question"` filter.
