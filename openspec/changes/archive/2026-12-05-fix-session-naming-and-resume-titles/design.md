# Design: fix-session-naming-and-resume-titles

## 1. Root Cause Summary

1. **Goal-started sessions bypass title generation**: `submit_prompt_for` (`crates/grow-runtime/src/controller.rs`) is the only entry point that claims `title_generation_claimed`, persists an immediate fallback `meta.title`, emits `RuntimeEvent::SessionTitleUpdated`, and spawns async `run_session_title`. Starting a session with `/goal set <objective>` (`execute_goal_slash_for` -> `set_goal_for` -> `post_to_inbox`) or model `create_goal` (`spawn_goal_command_driver` -> `GoalCommand::Create`) never runs `submit_prompt_for`, leaving `meta.title = None` and `meta.last_prompt = None` indefinitely.
2. **Concurrent full-snapshot title writes can clobber `manual_title` or `goal_state`**: Detached `run_session_title` completions previously committed `meta_snap.to_update_patch()` (a full `GrowSessionMeta` snapshot with `emit_nulls = true`) after dropping `meta.write()`, allowing an in-flight sideband task to overwrite a concurrent `rename_session` (`manualTitle = true`) or revert a concurrent `goal_state` transition (e.g. `Active -> Paused`) on disk.
3. **Fragmented title fallback chains & placeholder leaks**: `GrowSessionMeta::display_title()`, `build_runtime_snapshot()`, `HydrateSessionTitleFromDisk`, `Effect::ShowSessionInfo`, `Effect::DeepSearchSessions`, `session_startup.rs`, `app/mod.rs`, `sessions_cmd.rs`, `session_title_resolve.rs`, `transcript_projection.rs`, `views/dashboard/row.rs`, and `views/session_title.rs` duplicate inconsistent `title -> last_prompt` fallbacks that ignore `goal_state.objective`, leak `"Untitled session"` into `/info`, or render raw `\n`/skill XML in single-line surfaces.
4. **Abandoned empty sessions render as `"New session"` noise**: `session_list_entry_to_picker_entry`, `session_list_entry_to_roster`, and `Effect::DeepSearchSessions` read `entry.meta.display_title()` (which always falls back to `"New session"`), defeating both the `/resume` empty-summary check and `dashboard/row.rs`'s untitled-inactive filter. Meanwhile, image-only prompts leave `meta.last_prompt = None` because `submit_prompt_for` only inspected `plain_text`.
5. **Cold snapshot resume drops `manual_title`**: `SessionRuntimeSnapshot` omits `manual_title: bool`, so when `snapshot_has_title == true` skips `HydrateSessionTitleFromDisk`, `apply_snapshot_to_agent` restores `generated_session_title` without restoring `display_name`.

## 2. Architecture & Design Decisions

### 2.1 Single Authoritative Title Resolution (`crates/grow-runtime/src/storage.rs`)
- Add `pub(crate) fn usable_title_str(s: Option<&str>) -> Option<&str>` filtering out strings whose `.trim()` is empty or equals `"Untitled session"`.
- Add `GrowSessionMeta::resolved_title(&self) -> Option<&str>`:
  - Precedence: `usable_title_str(self.title.as_deref())` -> `usable_title_str(self.goal_state.as_ref().map(|g| g.objective.as_str()))` -> `usable_title_str(self.last_prompt.as_deref())`.
  - Returns the raw borrowed `&str` without mutating newlines, preserving exact matching/Debug-escaping semantics required by `session_title_resolve.rs`.
- Add `GrowSessionMeta::has_manual_title(&self) -> bool` returning `self.manual_title && usable_title_str(self.title.as_deref()).is_some()` so both `build_runtime_snapshot` and `Effect::HydrateSessionTitleFromDisk` share one cross-crate check.
- Replace `GrowSessionMeta::to_update_patch(&self)` with `GrowSessionMeta::to_non_title_update_patch(&self) -> Value` that omits `"title"` and `"manualTitle"` (keeping `to_metadata_value(&self)` unchanged for `create_session`, `fork_session`, and export). This establishes clean, disjoint two-domain write ownership on disk: post-creation `"title"` / `"manualTitle"` are exclusively persisted under `title_persist_mutex` via title-only partial merge-patches, so none of the 20+ non-title `persist_session_metadata` callers can ever revert an LLM title or erase a manual rename.
- `GrowSessionMeta::display_title(&self) -> &str` delegates directly to `self.resolved_title().unwrap_or("New session")`.
- `search_sessions_in` matches `entry.meta.id`, `usable_title_str(entry.meta.title.as_deref())`, `usable_title_str(entry.meta.goal_state.as_ref().map(|g| g.objective.as_str()))`, and `usable_title_str(entry.meta.last_prompt.as_deref())` in the metadata fast path (avoiding false matches on poisoned `"Untitled session"` titles).

### 2.2 Safe Title Seeding, Serialization & Partial Merge-Patch Persistence (`sideband.rs`, `controller.rs`)
- In `crates/grow-runtime/src/sideband.rs`, add `pub(crate) fn fallback_title_seed(user_message: &str) -> Option<String>`:
  - Runs `strip_system_reminder_blocks(user_message)` first; if empty after trimming, returns `None` (rejecting `"   "` and `<system-reminder>...</system-reminder>`-only inputs cleanly).
  - Derives `fallback = title_fallback_from_user_text(&without_reminders)`; rejects empty, `"Untitled session"`, or `"New session"` before any claim occurs.
- Add per-session `title_persist_mutex: Arc<tokio::sync::Mutex<()>>` on `ActiveSessionState` (and pass into `spawn_goal_command_driver`) plus `pub(crate) fn clamp_utf8_bytes` from `storage.rs`:
  - **Shared helper `seed_and_spawn_session_title(...)`**:
    1. Calls `fallback_title_seed(seed_text)`; if `None`, returns immediately without touching `title_generation_claimed`.
    2. Acquires `title_persist_mutex.lock().await`:
       - Under short `meta.write()`, checks `!meta.manual_title && usable_title_str(meta.title.as_deref()).is_none()`; if false, returns.
       - Atomically swaps `title_generation_claimed.swap(true, Ordering::AcqRel)`; if already claimed, returns.
       - Sets `meta.title = Some(fallback.clone())`.
       - Releases `meta.write()`, persists **title-only partial merge-patch** `json!({"title": clamp_utf8_bytes(&fallback, 512)})` via `session.update_metadata(..., UpdateMetadataOptions::default()).await`, and emits `RuntimeEvent::SessionTitleUpdated { session_id, title: fallback, is_manual: false }` before dropping `title_persist_mutex`.
    3. Spawns async `run_session_title(&bg_session, "main", &bg_seed, bg_title_model)`:
       - On `Ok(generated)`: acquires `title_persist_mutex.lock().await`; checks `!meta.manual_title` under short `meta.write()`; if manual rename occurred, aborts without writing or emitting; otherwise sets `meta.title = Some(generated.clone())`, releases `meta.write()`, persists **title-only partial merge-patch** `json!({"title": clamp_utf8_bytes(&generated, 512)})` via `session.update_metadata(..., UpdateMetadataOptions::default()).await`, and emits `RuntimeEvent::SessionTitleUpdated { session_id, title: generated, is_manual: false }` before dropping `title_persist_mutex`.
       - On `Err(err)`: logs debug and keeps the fallback title.
  - **`rename_session` (open session path)**:
    - Acquires `state.title_persist_mutex.lock().await`, sets `meta.title = Some(title.to_owned())`, `meta.manual_title = true`, `meta.updated_at_ms = now`, stores `title_generation_claimed = true`, persists **title-only partial merge-patch** `json!({"title": clamp_utf8_bytes(title, 512), "manualTitle": true})` via `state.session.update_metadata(..., UpdateMetadataOptions::default()).await` (matching offline `rename_session_via_server` and never clobbering concurrent `goal_state`/`model` writes), and emits `RuntimeEvent::SessionTitleUpdated { is_manual: true }` before releasing `title_persist_mutex`.
- **Call sites for `seed_and_spawn_session_title`**:
  1. `submit_prompt_for`:
     - Computes `display_text = format_prompt_display_text(&parts)` before the `meta.write()` lock.
     - Records `meta.last_prompt` from `plain_text` when non-empty, else from `display_text` (preserving visibility of image-only sessions in `/resume` and Dashboard).
     - After `persist_session_metadata`, invokes `seed_and_spawn_session_title` with `&plain_text` (so image-only prompts do NOT claim the semantic LLM title slot; a subsequent text turn still generates a descriptive LLM title).
  2. `set_goal_for`:
     - Strictly gated on **`is_active_goal`** (`goal.as_ref().filter(|g| g.status == GoalStatus::Active)`), so `/goal pause`, `Effect::CancelTurn { pause_goal: true }`, and edits on `Paused`/`Completed`/`Blocked` Goals never spawn `run_session_title`.
     - After `persist_session_metadata`, invokes `seed_and_spawn_session_title` with `&active_goal.objective`.
     - Note: in-memory `meta.updated_at_ms` may be stamped, while on-disk `updatedAt` remains Solaris-owned via `UpdateMetadataOptions::default()` (`touch_updated_at: false`) so background title updates do not reorder sessions.
  3. `GoalCommand::Create` inside `spawn_goal_command_driver`:
     - Moves `title_generation_claimed` creation right above `spawn_goal_command_driver` in `open_or_create_volume`, passing `Arc::clone(&title_generation_claimed)`, `Arc::clone(&title_persist_mutex)`, and `Arc::clone(&self.config)`.
     - After `persist_session_metadata`, invokes `seed_and_spawn_session_title` with `&objective`.
- `initial_title_claimed` in `open_or_create_volume` treats blank or `"Untitled session"` titles as unclaimed (`m.manual_title || usable_title_str(m.title.as_deref()).is_some()`).

### 2.3 Snapshot Title & `manual_title` Fidelity (`events.rs`, `controller.rs`, `pager`)
- Add `#[serde(default)] pub manual_title: bool` to `SessionRuntimeSnapshot` (`crates/grow-runtime/src/events.rs`) and update the 4 existing test struct literals in `pager`.
- In `build_runtime_snapshot` (`crates/grow-runtime/src/controller.rs`):
  - `title`: prefers `usable_title_str(meta.title.as_deref()).map(str::to_owned)`, else `meta.resolved_title().map(title_fallback_from_user_text)` (single-line bounded fallback for legacy disk Goal sessions), else `"Untitled session"`.
  - `manual_title`: `meta.has_manual_title()`.
- Share one `usable_snapshot_title(snap: &SessionRuntimeSnapshot) -> Option<&str>` helper in `pager` (filtering blank and `"Untitled session"` after trimming) across:
  1. `apply_snapshot_to_agent` (`crates/codegen/pager/src/app/runtime_handler.rs`): when `agent.display_name.is_none()` and `usable_snapshot_title(snap)` is `Some(trimmed)`: if `snap.manual_title`, set `agent.display_name = Some(trimmed.to_owned())`; set `agent.generated_session_title = Some(trimmed.to_owned())`. Never clobbers an already-set local `display_name`.
  2. `load.rs:591-593` (`snapshot_has_title = snapshot.as_deref().and_then(usable_snapshot_title).is_some()`).
  3. `Effect::ShowSessionInfo` (`crates/codegen/pager/src/app/root/effects/mod.rs:2360`): `let title = usable_snapshot_title(&snap).map(str::to_owned);` so `/info` and the Usage modal Session Info tab never print `Title: Untitled session`.

### 2.4 Unified Single-Line Display Cleaning & Pager/CLI Surfaces
- Add one shared single-line display-cleaning helper in `pager` (`clean_single_line_session_title(raw: &str) -> Option<String>`): applies `extract_skill_display_text(raw)` and collapses whitespace/newlines to a single space (`split_whitespace().collect::<Vec<_>>().join(" ")`), returning `None` if empty.
- Apply `entry.meta.resolved_title().and_then(clean_single_line_session_title)` across all single-line display consumers:
  - `helpers.rs`:
    - `session_list_entry_to_picker_entry`: returns `None` when no cleaned title exists (filtering abandoned 0-prompt sessions out of `/resume`).
    - `session_list_entry_to_roster`: sets `title: entry.meta.resolved_title().and_then(clean_single_line_session_title)` so abandoned empty sessions emit `title = None` and stay hidden on Dashboard while avoiding `\n` -> `U+FFFD` glyphs or raw skill XML.
  - `effects/mod.rs`:
    - `FetchSessionList` and `FetchDashboardSessions`: map `cwd_entries` via `filter_map(session_list_entry_to_picker_entry)` before checking `!mapped.is_empty()` for CWD-to-All fallback.
    - `Effect::DeepSearchSessions`: filters out entries whose `entry.meta.resolved_title().and_then(clean_single_line_session_title)` is `None` (preventing abandoned sessions from reappearing via raw `journal.jsonl` hits as `"New session"`), uses the cleaned title for `summary`, and falls back `snippet` to `goal_state.objective` when `last_prompt` is absent.
    - `Effect::HydrateSessionTitleFromDisk`: uses `meta.resolved_title().and_then(clean_single_line_session_title)` and `meta.has_manual_title()`.
  - `app/mod.rs:364` & `session_startup.rs:311-315, 521-525`: use `meta.resolved_title().and_then(clean_single_line_session_title)` so startup terminal titles strip skill XML and collapse newlines with spaces instead of gluing words together.
  - `sessions_cmd.rs`: uses `meta.resolved_title().and_then(clean_single_line_session_title).unwrap_or_else(|| "(untitled)".into())` in both `SessionsCommand::Search` and `print_sessions_grouped`, and falls back `snippet` to `goal_state.objective` when `last_prompt` is absent.
- Reserve raw `entry.meta.resolved_title()` (preserving `\n`) for:
  - `session_title_resolve.rs::entry_display_title` (`entry.meta.resolved_title().unwrap_or("")`), keeping exact matching and Debug-escaping (`"Dup\\nTitle"`).
  - `transcript_projection.rs:187` (`m.resolved_title().map(str::to_owned)`) for structured export data.
- Live in-memory Pager fallbacks (`views/dashboard/row.rs::is_empty_top_level`, `top_level_label`, and `views/session_title.rs::entry_title`): also check `agent.session.goal_state.as_ref().map(|g| g.objective.as_str())` before falling back to `pending_prompts` / `first_user_prompt` / `"New session #<id>"` / `"session <id>"`, keeping live in-memory precedence aligned with `GrowSessionMeta::resolved_title()`.

## 3. Verification Plan
- **Unit tests (`grow-runtime`)**:
  - `storage.rs`: `resolved_title()` / `display_title()` precedence (`title > goal_state.objective > last_prompt > "New session"`), blank & `"Untitled session"` filtering, raw newline preservation, and `search_sessions_in` matching `goal_state.objective` while ignoring poisoned `"Untitled session"`.
  - `sideband.rs`: `fallback_title_seed` rejects `"   "`, `<system-reminder>`-only blocks, and `"Untitled session"` without claiming.
  - `controller.rs`:
    1. `/goal set` (`execute_goal_slash_for` / active `set_goal_for`) in a brand-new session immediately persists fallback `meta.title`, emits `SessionTitleUpdated`, asynchronously refines via `run_session_title`, and surfaces the exact same title in `build_runtime_snapshot` (terminal title) and `list_sessions` (`/resume`).
    2. `set_goal_for` with `Paused`/`Completed`/`Blocked` does NOT claim `title_generation_claimed` or spawn `run_session_title`.
    3. Model `GoalCommand::Create` seeds and refines session title identically when untitled, and never overwrites `manual_title`.
    4. Concurrent `rename_session`, concurrent `goal_state` transition, and stale `persist_session_metadata` (`to_non_title_update_patch`) racing in-flight `run_session_title` never clobber `title`, `manualTitle`, or `goalState` on disk (disjoint two-domain merge-patches + `title_persist_mutex`).
    5. Image-only `submit_prompt_for` populates `meta.last_prompt` (`"[1 attached image(s)]"`) without consuming `title_generation_claimed`, allowing a later text prompt to generate an LLM title.
    6. Resuming a legacy disk session with `title = None, last_prompt = None, goal_state = Some(GoalState { .. })` populates a clean non-placeholder `snapshot.title`, and resuming a manually renamed session sets `snapshot.manual_title = true`.
- **Unit tests (`pager`)**:
  - `runtime_handler.rs`: `apply_snapshot_to_agent` restores `display_name` on cold resume when `snap.manual_title == true` without overwriting an existing live `display_name`, and `usable_snapshot_title` rejects `"Untitled session"`.
  - `helpers.rs` / `session_title_resolve_tests.rs` / `dashboard/row.rs` / `views/session_title.rs`:
    - `session_list_entry_to_picker_entry` resolves Goal-only and image-only sessions to clean single-line summaries (stripping skill XML & collapsing `\n`) and omits truly empty untitled sessions.
    - `session_list_entry_to_roster` emits `title = None` for empty untitled sessions and single-line cleaned titles for Goal/multi-line sessions.
    - `select_by_title` matches Goal-only sessions while preserving raw `\n` Debug escaping.
    - `is_empty_top_level` / `top_level_label` / `entry_title` honor `agent.session.goal_state`.
    - `DeepSearchSessions` title filter omits empty sessions and `ShowSessionInfo` omits `"Untitled session"`.
