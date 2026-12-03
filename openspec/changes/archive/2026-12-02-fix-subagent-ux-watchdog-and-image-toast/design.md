# Design: Subagent Metadata, Watchdog Resolution, Delegated Prompt Block, and Image Toast Hygiene

## 1. Image Draft Toast Removal
- In `crates/codegen/pager/src/app/root/event_loop.rs`, keep `app.mark_input_ram_only(agent_id, prompt_id.clone())` and `unified_log::info("input_intent.memory_only.start", ...)` intact so RAM-only image input tracking is unchanged, while removing the disruptive `agent.show_toast(...)`.

## 2. Authoritative Subagent Metadata & Live Title Updates
- **Runtime contract (`crates/grow-runtime/src/events.rs`)**:
  - Add optional fields to `SubagentEntry`: `description: Option<String>`, `initial_prompt: Option<String>`, `model: Option<String>`.
  - Add `RuntimeEvent::SubagentUpdated(SubagentEntry)`.
- **Runtime projection (`crates/grow-runtime/src/controller.rs`)**:
  - Add `build_subagent_entry_from_conv(session, conv_val)` and `build_subagent_entry_by_id(session, cid)` shared by `build_runtime_snapshot` and `project_solaris_watch_event`.
  - Read `profileKey`/`profileId`, `activeBinding.model`, `metadata.cwd`, and the child's first `"user"` message via O(1) `session.messages_page(MessagesPageOptions::around(0, 0, 2).with_conversation_id(cid))`.
  - Derive a clean single-line `description` from explicit conversation metadata (`metadata.title` / `metadata.description` / `title`) when present, otherwise from `initial_prompt` (stripping `<system-reminder>` tags, skill XML wrappers, and leading markdown heading markers, bounded to 120 Unicode chars).
  - Track `seen_subagents: HashSet<String>` in the watch-stream task so the first event for any child conversation—as well as every child `turn_started` and `conversation_state` event—emits `RuntimeEvent::SubagentUpdated` *before* the corresponding `TurnStarted` / `ConversationPhaseChanged` / streaming event.
- **Pager projection (`crates/codegen/pager/src/app/subagent.rs`, `runtime_handler.rs`)**:
  - Normalize plugin-namespaced `profile_id` (`agent:` stripped, `__` rendered as `/`) so `format_subagent_label` produces concise readable labels (e.g. `Explore`, `General`, `Software-engineering/software-architect`).
  - Populate `SubagentInfo::from_runtime_entry` with `description` (preferring `entry.description`, then `entry.active_headline`, falling back to `""` when `subagent_type` is known or `conversation_id` only for generic `"subagent"`), `model`, and `prompt`.
  - Upgrade `ensure_child_subagent` so arriving `entry_hint` merges authoritative `subagent_type`, `description`, `model`, `prompt`, `worktree_path`, and `activity_label` into existing `SubagentInfo` entries and updates the parent scrollback's `SubagentBlock` in place (`invalidate_cache` + `mark_height_dirty`).

## 3. Turn Watchdog Heartbeat & Child Status Resolution
- **Heartbeat (`crates/codegen/pager/src/app/runtime_handler.rs`)**:
  - Add a shared helper (`note_live_turn_activity`) invoked via `ensure_streaming_turn_active` and active child `ConversationPhaseChanged` updates to stamp `target.session.last_prompt_event_at = Some(Instant::now())` and clear `WaitingReason::ObservationUnknown` / `WaitingReason::DeliveryPending` whenever live runtime events arrive.
- **Child conversation lookup (`crates/grow-runtime/src/controller.rs`)**:
  - Generalize `is_root_conversation_active` to `is_conversation_active(session, conversation_id)`.
  - Update `RuntimeController::query_prompt_status_for` to resolve `(Arc<ActiveSessionState>, target_conversation_id)`: if `session_id` does not match an open root session ID, scan open sessions in `self.pool` for one owning a conversation with `conversationId == cid`.
  - Query `state.session.turns(Some(&target_cid))` and `is_conversation_active(&state.session, &target_cid)` (limiting `draft_queue` checks to `"main"`), returning authoritative `Running` / `Terminal` / `Absent` status instead of `None` (`Unavailable`).

## 4. Delegated Prompt UI Block & Child Replay Parity
- **Block styling (`crates/codegen/pager/src/scrollback/blocks/user.rs`, `block.rs`, `export.rs`, `dispatch/rewind.rs`)**:
  - Reuse `UserPromptBlock` (no separate block enum variant) by adding `pub delegated_from: Option<String>` and `UserPromptBlock::delegated(text, source)`.
  - Render delegated prompts with a distinct `theme.accent_assistant` left accent stripe (`accent()`), a non-selectable band header row (`↳ Delegated from <source>`), and selectable/copyable/foldable prompt body lines inside the elevated prompt band (capping body lines to `COLLAPSED_MAX_LINES` when collapsed).
  - Exclude delegated prompts from root rewind prompt indexing (`dispatch/rewind.rs`) and label them distinctly in Markdown exports (`Delegated Prompt (<source>)`).
- **Idempotent injection across live & replay paths**:
  - Assign deterministic `message_id = format!("delegated-prompt:{conversation_id}")`.
  - Annotate the delegated prompt header with `→ <agent>` when the child's dispatched agent is meaningful and differs from the main agent (`root.session.agent_name()` / `"orchestrator"`), sync `child_view.session.apply_agent_name(...)`, and show `self.subagent_type` on `SubagentBlockKind::Started` in parent scrollback.
  - Store canonical `agentName` inside child conversation metadata during `resolve_spawn` so plugin/custom names (e.g. `software-engineering/software-architect`) round-trip losslessly across live events and offline journal replay.
  - Live path (`runtime_handler.rs`): when `SubagentUpdated` or `Snapshot` supplies `initial_prompt`, ensure the delegated prompt block exists in `child_view.scrollback` (pushing when empty, prepending at index 0 via `prepend_child_seed_history` if streaming already began, updating target agent metadata if upgraded later without duplicating).
  - Replay / seed-history path (`acp/meta.rs`, `acp/tracker.rs`, `transcript_projection.rs`, `app/subagent/seed_history.rs`):
    - Add `user_message_chunk_meta::DELEGATED_FROM = "delegatedFrom"` and `DELEGATED_AGENT = "delegatedAgent"` so `AcpUpdateTracker::handle_user_message` constructs `UserPromptBlock::delegated_with_agent(...)`.
    - Unpack Solaris v1 `changes` journal batches (`conversation:<cid>` and `conv:<cid>:msg:<index>`) inside `parse_solaris_trace`, and mark a child conversation's initial user message with `delegatedFrom`, optional `delegatedAgent`, and `delegated-prompt:<cid>`.
    - Deduplicate matching `message_id` delegated prompt entries when `install_prefix` prepends seed history onto a live child scrollback.

## 5. Mid-Turn Interjection / Steer & Queue-Drain Scrollback Projection
- **Runtime event (`crates/grow-runtime/src/events.rs`, `controller.rs`)**:
  - Add `RuntimeEvent::UserPromptAccepted { conversation_id, message_id, text, is_interjection }`.
  - Emit `UserPromptAccepted` after durable acceptance in:
    1. `submit_prompt_for` when `force_steer == true` (`is_interjection: true` on `directive("steer")`, `is_interjection: false` on active->idle TOCTOU fallback `submit_parts`).
    2. `queue_interject_for` (`is_interjection: true` on `directive("steer")`, `is_interjection: false` on idle fallback `submit_parts`).
    3. `drain_next_ready_draft_if_idle` (`is_interjection: false` after `submit_parts` succeeds).
- **Pager handling (`crates/codegen/pager/src/app/runtime_handler.rs`, `acp/tracker.rs`)**:
  - On `RuntimeEvent::UserPromptAccepted`, deduplicate by `message_id`, finish any open thinking or streaming assistant block *without* draining `pending_tools` (so ongoing `conversation_observe` / subagent wait tools stay alive), and push `UserPromptBlock::interjection(text)` (when `is_interjection`) or `UserPromptBlock::new(text)` (when starting an idle turn from queue drain).
