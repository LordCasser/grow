# Design

## 1. Markdown Prose Reference Boundaries (`crates/codegen/markdown/src/parse.rs`)

- Pass the full source text (or preceding character at `base + token_start + trimmed_start`) into `prose_reference_candidates`.
- Reject unquoted local path candidates when:
  - Immediately preceded by `` ` ``, ASCII alphanumeric, CJK/letter character, or closing bracket (`)`, `）`, `]`, `}`).
  - The token contains CJK/prose sentence punctuation (`。`, `！`, `？`, `（`, `）`, `，`, `、`, `；`, `：`, `“`, `”`, `「`, `」`, `『`, `』`).
  - After stripping leading anchor prefix (`/`, `\`, `./`, `../`, `~/`, `~\`, `X:/`, `X:\`) and trailing slashes, the remaining path has **no** internal `/` or `\` separator (fewer than 2 segments). A single `/token` is never compacted into a `file://` hyperlink.

## 2. Orchestrator + Goal Composition & Live Goal Usage (`crates/grow-runtime`, `crates/codegen/pager`)

- **Behavior preservation**:
  - When `execute_goal_slash_for("set" | "resume")` or `GoalCommand::Create` runs while `behavior == BehaviorId::Orchestrator`, keep `BehaviorId::Orchestrator` instead of switching to `BehaviorId::Goal`.
  - Allow `get_goal` and `update_goal` in `effective_tools_for_behavior(..., BehaviorId::Orchestrator, _)` so an Orchestrator pursuing a Goal can inspect and update Goal status without gaining file-mutation tools.
  - Whenever an active Goal exists (`goal_state.status == GoalStatus::Active`), apply Solaris `settlePolicy = "goal"` and `allowAskUser = false` regardless of whether behavior is `Goal` or `Orchestrator`; when Goal is paused/cleared/completed/blocked, restore `settlePolicy = "default"` and behavior's normal `allowAskUser`.
  - Switching between `Goal` and `Orchestrator` preserves an active Goal instead of auto-pausing it; switching away to `Normal`/`Plan`/`Workflow` pauses an active Goal as before.
- **Live Goal usage & per-step context updates**:
  - Add `GoalUsageTotals` (`total_tokens`, `input_cache_hit_tokens`, `input_cache_miss_tokens`, `input_unclassified_tokens`, `output_tokens`) plus `baseline_usage`, `usage`, `created_at`, `updated_at` (all `#[serde(default)]`) to `grow_runtime::GoalState`.
  - On Goal creation, snapshot current `session.usage(None, None)` into `baseline_usage` (and `baseline_tokens`) and stamp `created_at`/`updated_at`.
  - Add a shared helper `refresh_live_usage_and_goal(...)` called on:
    1. `turn_completed` (main and child conversations)
    2. completed `"tool"` events (throttled cheaply when total tokens or context budget changes)
    3. `compaction_settled` and `build_runtime_snapshot`
    It reads `session.usage(None, None)` (full session including descendants + sidebands), computes `GoalUsageTotals` delta from `baseline_usage`, updates `GoalState.usage` and `updated_at`, persists periodically on turn/goal boundaries, and emits `RuntimeEvent::ContextUpdated`, `RuntimeEvent::UsageUpdated(PromptUsage)`, and `RuntimeEvent::GoalUpdated(Some(goal))`.
  - In `GoalDisplayState::from_runtime_goal`, map `tokens_used`, `usage_breakdown`, `created_at`, `updated_at`, and `elapsed_ms` (derived from `created_at` when Active, clamped by `floor_ms`) directly from `GoalState` instead of zeros.

## 3. Scrollback History Paging & Hydration

- Give `AgentView` a `history_conversation_id: String` (default `"main"`, set to `conversation_id` on child `AgentView`s) and use it in `request_history_page` instead of hardcoding `"main"`.
- In `mouse.rs::scroll_from_scrollbar`, always invoke `request_history_at_viewport_boundary` when clicking at the top (`after == 0`) or bottom (`!has_content_below`), even if `after == before` (content shorter than viewport).
- In `AgentView::apply_history_page_loaded`, return a flag or allow the caller (`task_result.rs`) to chain a `Before` page fetch automatically when a `Latest` or `Before` load still has `has_older == true` and the current scrollback's total rendered height does not yet exceed the viewport height (bounded to avoid unbounded fetches on empty pages), ensuring heavily verb-folded sessions immediately fill the viewport and allow upward scrolling.
- In `convert_raw_positions_to_transcript`, use `extract_solaris_message_text` so messages storing text in `parts` hydrate identically to `content` strings.

## 4. `Edit` Default Expansion Setting & Untrusted Summary Fix

- In `crates/codegen/pager/src/acp/tracker.rs`: only mark `EditToolCallBlock` `summary_untrusted` when settled (`!pending`) or when multiple `Diff` entries exist — never merely because a pending placeholder has not received `raw_input` yet.
- In `crates/codegen/pager/src/scrollback/state/mod.rs::replace_tool_block`: when `old.summary_untrusted && !new.summary_untrusted && !entry.display_mode_pinned`, re-apply `edit_default_display_mode(expanded_by_default, new)` so settled edits snap cleanly to the configured default.
- Expose `edit_expanded_by_default` (`SettingOwner::Pager`, `SettingCategory::Appearance`, default `false`) across `pager-render` (`persist_edit_expanded_by_default` writing `[pager.scrollback.blocks.edit].expanded_by_default` in `$GROW_HOME/config.toml`), `settings/defs.rs`, `settings/registry.rs`, `settings_modal/state.rs`, `dispatch/settings/{setters,ui}.rs`, `dispatch/router.rs`, and `effects/helpers.rs`.
- Live-applying `edit_expanded_by_default` updates `app.appearance.scrollback.blocks.edit.expanded_by_default`, calls `set_appearance`, and re-applies `edit_default_display_mode` to all unpinned `Edit` entries across open root and child scrollbacks.

## 5. `ReadArtifact` Projection, Attribution & Async ReAct Status Mapping

- In `crates/grow-runtime/src/controller.rs`:
  - Map Solaris `"not-executed"` → `ToolCallLifecycle::Cancelled` and `"backgrounded"` → `ToolCallLifecycle::Running`.
  - Update `extract_solaris_tool_output` so top-level structured tool values (e.g. `read_artifact`'s `{ artifactRef, text, nextOffset, totalBytes, done }`) are preserved when `receiptContent`/`output`/`result` are absent, and extract `output_text` from `promptText`, `receiptContent`, or `text`.
  - Record lightweight `artifact_ref -> source_label` mappings in `LiveToolGateState` whenever a tool output/receipt references an artifact (`p1.<hex>` or `artifactRef`), and attach `"artifactSource"` to `read_artifact` `raw_output` when known.
- In `crates/codegen/pager`:
  - Add `VerbGroupKind::Artifact` (`"Read N artifacts"` / `"Reading N artifacts"`) and classify `read_artifact` under `VerbGroupKind::Artifact` with `system_action: false`, so consecutive reads/artifacts/commands stay in one clean activity run.
  - Format `read_artifact` rows with human-readable provenance and byte range (`Read artifact · <source> (7.6–15.4 KB / 26.6 KB)` or `(15.4–26.6 KB · done)`) and attach the read `text` slice as expandable output.

## 6. Child Conversation Titles (Dispatch Convention + Sideband Summarization)

- In `crates/grow-runtime/src/presets.rs`: instruct coordinators calling `conversation_spawn` that they may begin `prompt` with `Title: <concise 4–10 word task title>`.
- In `subagent_description_from_prompt`: detect explicit `Title:` / `标题:` / `Task:` prefix on the first non-empty line and use it directly without triggering sideband summarization.
- In `crates/grow-runtime/src/sideband.rs`: add `run_child_conversation_title` using tool-free sideband structured JSON (`{"task_title":"..."}`, 15s timeout, concise 4–10 word summary in the prompt's language, no CLI flags or quotes).
- Store generated child titles in `LiveToolGateState.child_titles` and `GrowSessionMeta.child_titles` (persisted across resume). When a child conversation starts without an explicit `Title:` line, emit immediate heuristic fallback and spawn a single non-blocking sideband task per child that persists and emits `RuntimeEvent::SubagentUpdated` with the summarized title.
