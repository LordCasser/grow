# Design: Grow v3 Multi-Session Pool & Layered Session Load Architecture

## Architectural Principles

1. **Control-First, Content-Lazy**: Opening or switching a session must return authoritative control state (`model`, `behavior`, `permission_mode`, `context`, `usage`, `todos`, `goal`, `subagents`, `history: HistoryMeta`) immediately without copying full message payloads or blocking the UI thread on transcript layout.
2. **Exact Session Ownership (Closes F2)**: Every live session opened in-process lives in `RuntimeController`'s session pool keyed by `session_id`. Commands from Pager pass explicit `session_id`, and `RuntimeEventEnvelope { session_id, event }` routes live deltas/updates strictly to the owning `AgentView`.
3. **Native Solaris `v0.10.0` Indexed & Lock-Free Read Seam**: `grow-runtime` concentrates all historical message reading behind `read_messages_page`, `read_timeline_catalog`, `read_prompt_history`, `read_all_messages`, `inspect_session`, and `list_session_summaries`, backed directly by Solaris `v0.10.0`'s O(working_set) `prefix_lazy` cold open, zero-body-pread `message_summaries`, O(page) `messages_page`, and 100% lock-free `SessionInspector` — eliminating hand-rolled `journal.jsonl` parsing and O(all_history) `Session::messages()` calls across `grow-runtime` with zero Pager churn.
4. **Minimal Entities**: Reuse existing `ScrollbackState` (`replace_history_range` / `insert_history_at_offset`), `ScrollAnchor` bookmarking, `AgentView`'s `history_*` state fields, Solaris `v0.9.0` pure-data `AgentServerOptions.skills` / `UpdateSurfacePatch::with_skills` (zero `_skills/` disk I/O), and Solaris `AgentServer::fork_session` in-place quiescent fork — no second storage engine (`redb`) and no ACP cursor signing layer.

## Component Design

### 1. `RuntimeController` Session Pool & Event Envelope (`crates/grow-runtime/src/controller.rs`, `events.rs`)

- Replace `active: AsyncMutex<Option<Arc<ActiveSessionState>>>` with `pool: AsyncMutex<SessionPoolState>` containing:
  - `focused_id: Option<String>`
  - `sessions: IndexMap<String, Arc<ActiveSessionState>>`
- `resolve_session(&self, session_id: Option<&str>) -> anyhow::Result<Arc<ActiveSessionState>>`:
  - When `Some(sid)`: look up `sid` in `pool.sessions`; if missing, return an explicit error (`"session '<sid>' is not open in runtime"`) — NEVER silently fall back to a different session!
  - When `None`: return the focused session (`focused_id`).
- `focus_session(&self, session_id: &str) -> anyhow::Result<()>`: sets `focused_id` if `session_id` is open in `pool.sessions`.
- `load_session(&self, session_id: &str)`:
  - If `session_id` is already in `pool.sessions` AND `state.session.view().is_ok()`, set `focused_id = Some(session_id)` and return a fresh lightweight `SessionRuntimeSnapshot` immediately (preserving `SessionOverlay` and avoiding disk I/O).
  - Otherwise open `session_id` and insert it into `pool.sessions` without closing other live sessions in the pool, setting `focused_id = Some(session_id)`.
- `close_session(&self, session_id: &str, reason: &str)` closes one session cleanly and moves `focused_id` if needed; `close_active_session` closes the focused session; `shutdown` drains and closes every session in `pool.sessions`.
- `fork_session_at_point`:
  - When `parent_id` is open in `pool.sessions`, call `parent_state.server.fork_session(&parent_id, opts)` directly so Solaris forks a quiescent open parent in-place **without closing the parent or releasing its lock or dropping its `SessionOverlay`**; close only the temporary `forked_session` handle returned by `fork_session`, write `grow-session.json` + copy `file-baselines/`, then open the child via `load_session(&child_id)` into `pool.sessions` alongside the still-live parent and copy `inherited_overlay` + Solaris `Memory` overrides.
- Hot-reload (`reconcile_from_disk_with_hint`, `reconcile_mcp_servers_into_all`): iterates a cloned snapshot of ALL live sessions in `pool.sessions` outside the pool lock so every open view receives updated providers, profiles, skills, hooks, and MCP tool groups.
- `RuntimeEventEnvelope { pub session_id: Option<String>, pub event: RuntimeEvent }`:
  - Session-scoped events emitted by `spawn_watch_driver`, `spawn_interaction_driver`, `spawn_goal_command_driver`, `spawn_workflow_command_driver`, `spawn_tool_notification_pump`, and `RuntimeController` session mutations carry `session_id: Some(state.session_id.clone())`.
  - Global events (`McpInitProgress`, `McpServersUpdated`, `SkillsUpdated`, `HooksUpdated`, `ModelsUpdated`, `ConfigReloaded`, `ConfigReloadWarning`) carry `session_id: None`.

### 2. Startup Caching, Pure-Data Skills Surface & Non-Blocking `SessionStart` Hooks

- Add `prompt_catalog_cache: RwLock<Option<CachedPromptCatalog>>` on `RuntimeController` keyed by `(cwd, config_revision, is_non_interactive, selected_agent_identity, extra_rules)`. Invalidate on disk hot-reload (`config_changed || skills_changed || agents_changed`).
- Adopt Solaris `v0.9.0`'s pure-data `AgentServerOptions::with_skills` / `UpdateSurfacePatch::with_skills` (`presets::build_solaris_skills_surface`), completely eliminating `<volume>/_skills/*.md` disk materialization on session open/hot-reload.
- Spawn `hooks.notify_session_start(...)` asynchronously in a detached task during `open_or_create_volume` so slow external `SessionStart` shell hooks never stall session open.

### 3. Lightweight `SessionRuntimeSnapshot` + Unified Paging & Timeline APIs

- Replace `SessionRuntimeSnapshot.messages: Vec<TranscriptMessage>` with `pub history: HistoryMeta` (`total_messages`, `total_turns`, `latest_index`).
- Add `HistoryPageQuery` (`Latest { limit }`, `Before { before_index, limit }`, `After { after_index, limit }`, `Around { target_index, before, after }`), `HistoryPage`, and `TimelineCatalogEntry`.
- `RuntimeController::read_messages_page(session_id, conversation_id, query, max_bytes)`:
  - Resolves either live `&Session` (when open in `pool.sessions`) or a lock-free `SessionInspector` via `AgentServer::inspect_session` (when closed/offline, inside `spawn_blocking`).
  - Uses zero-body-pread `message_summaries(roles: ["user", "assistant", "system"])` to determine exact non-tool `total_messages`, `[start..end]` indices, conservative `max_bytes` lower-bound pre-trim, and whether trailing `role == "tool"` records follow the last selected message.
  - Fetches ONLY the selected raw index range via Solaris `v0.10.0` `messages_page` (O(page) verified `pread`s), pairs page-local `role == "tool"` results by `callId`, and enforces exact `max_bytes` clamping with `has_older`/`has_newer`.
- `RuntimeController::read_timeline_catalog(session_id, conversation_id)`:
  - Queries `message_summaries(roles: ["user"], max_preview_chars: 160)` (zero `journal.jsonl` body `pread`s) and projects `(ordinal, message_index, normalized_preview, created_at)` for every non-synthetic user turn.
- `RuntimeController::read_prompt_history(session_id)`:
  - Queries `message_summaries(roles: ["user"], max_preview_chars: 512)` (zero body `pread`s for prompts `<= 512` chars; targeted single-message `messages_page(Around)` only when `content_bytes > preview.len()`).
- `RuntimeController::inspect_session(session_id)` & `RuntimeController::list_session_summaries()`:
  - Expose Solaris `v0.10.0`'s lock-free read-only `SessionInspector` and fault-tolerant O(1) `SessionSummary` listing over `$GROW_HOME/sessions/`.
- `build_runtime_snapshot` & `suggest_next_prompt` & `workflow_host`:
  - Replace all remaining O(all_history) `messages()` calls with zero-pread `message_summaries` (`HistoryMeta`, empty-check) and O(1) `messages_page(Latest)` (last assistant reply).

### 4. Pager Off-Thread Projection, Virtual Window, Timeline Rail & Subagent Reads

- **Control Hydration (`handle_session_loaded`)**:
  - Applies lightweight `SessionRuntimeSnapshot` immediately (models, behavior, usage, context, todos, goal, subagents, title, agent_name), skips redundant `HydrateSessionTitleFromDisk` / `FetchSessionAgentName` when snapshot already provided them, and makes the view immediately interactive.
  - If `snap.history.total_messages > 0`, arms `HistoryWindow` (new `history_generation`) and emits `Effect::ReadHistoryPage(Latest)` + `Effect::ReadHistoryTimeline`.
- **Off-Thread Projection (`Effect::ReadHistoryPage` -> `TaskResult::HistoryPageLoaded`)**:
  - Calls `rt.read_messages_page(...)`, then inside `tokio::task::spawn_blocking` constructs `TranscriptProjection::from_messages(&page.messages)` and invokes `entry.prepare_source_line_widths()` on every entry OFF the UI thread.
  - Main thread checks `agent.history_generation == generation` and merges into `agent.scrollback`:
    - `Latest`: installs via `replace_history_prefix(scrollback, 0, commit_history)` (preserving any live rows that arrived concurrently).
    - `Before`: prepends older rows ahead of the current history prefix while preserving `ScrollAnchor` (zero viewport jump) and existing live tail!
    - `After`: appends newer history rows after the current history prefix (before live tail) while preserving `ScrollAnchor`.
    - `Around`: replaces the history prefix with the centered window and jumps to the target turn inside the new window while preserving live tail.
- **Viewport Boundary Navigation (`history_navigation.rs`)**:
  - Restores boundary detection in `request_history_at_viewport_boundary`: when scrolling up near the top (`scroll_offset <= 6`) with `has_older`, emits `ReadHistoryPage(Before)`; when scrolling down near the end of an `Around` window with `has_newer`, emits `ReadHistoryPage(After)`. Coalesces to at most 1 in-flight request per agent.
- **Timeline Rail (`history_timeline.rs`)**:
  - Stores `Vec<TimelineCatalogEntry>` from `TaskResult::HistoryTimelineLoaded`.
  - Reports full `total_turns` to the rail, serves hover previews for loaded and unloaded turns alike, and on `TimelineHit::Tick(ordinal)` either jumps locally if loaded or emits `ReadHistoryPage(Around { target_index })` if unloaded.
- **Subagent History (`Effect::ReadChildSeedHistory`)**:
  - Queries `rt.read_messages_page(&root_sid, &child_sid, HistoryPageQuery::Latest { limit: 256 }, ...)` in memory first, falling back to `journal.jsonl` only when closed — eliminating `collect_trace_files_recursive` full-volume disk reads.
- **Multi-View Focus & Routing**:
  - `event_loop.rs` tracks `last_focused_runtime_sid` and emits `Effect::FocusSession { session_id }` whenever the foreground `AgentView`'s bound session changes across any switch path (`switch_to_agent`, Dashboard, `Ctrl+Tab`, `/resume` already-open, or closing views), keeping `RuntimeController.focused_id` synced without disturbing `dispatch()` unit tests.
  - All session-scoped Effects (`SendPrompt`, `SendPromptBlocks`, `SendBashCommand`, `CancelTurn`, `SwitchModel`, `SwitchBehavior`, `SwitchAgent`, `RewindPreview`, `RewindExecute`, `ForkSession`, scoped MCP/Skill/Hook toggles, etc.) pass explicit `Some(session_id)` to `RuntimeController`.
  - `handle_runtime_event(envelope, app)` routes every session-scoped event strictly via `envelope.session_id` -> `resolve_target_root_agent_id` (exact bound session match only).
