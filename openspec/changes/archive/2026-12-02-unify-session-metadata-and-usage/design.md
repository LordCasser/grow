# Design: Unify Session Metadata, 5D Usage, and P0 Trust/Tool Fixes

## 1. Engine-Authoritative Session Metadata (`session:meta.metadata`)

### Wire Schema (`SessionMetadataDoc`)
Stored as a flat camelCase JSON object in Solaris `session:meta.metadata` (distinct from `conversation:<cid>.metadata`):
- Identity/timestamps (`id`, `created_at_ms`, `updated_at_ms`) come directly from Solaris `SessionSummary` / `InspectorSessionView` / `Session::view()` (`sessionId`, `createdAt`, `updatedAt`) rather than duplicating them inside `metadata`.
- Dead field `last_response` is removed.
- Retained fields in `metadata`:
  - `cwd: String`
  - `title?: String`, `manualTitle?: bool`
  - `worktreeBranch?: String`, `worktreePath?: String`, `forkedFrom?: String`
  - `model?: String`, `reasoningEffort?: ReasoningEffort`, `agentName?: String`
  - `sandboxProfile?: String`, `gitHead?: String`
  - `behavior?: BehaviorId`, `permissionMode?: PermissionMode`
  - `lastPrompt?: String` (clamped `<= 240` chars / `<= 1024` bytes)
  - `goalState?: GoalState` (byte-clamped fields: `objective <= 2048` B, `summary`/`last_blocker` `<= 2048` B, `criteria` total `<= 2048` B; `Option` fields omit `None`)
- `GrowSessionMeta::to_metadata_value()` guarantees serialized UTF-8 byte length `<= 16_384` bytes (truncating `lastPrompt` / `goalState` if ever needed so `Session::update_metadata` never fails with `400 invalid-input`).
- `GrowSessionMeta::from_solaris_summary(id, created_at_ms, updated_at_ms, metadata)` reconstructs the typed host struct uniformly from `SessionSummary`, `InspectorSessionView`, `Session::view()`, or `journal.jsonl` `session:meta` record.

### Read / Write Paths
- **Lock-free listing & lookup** (`storage.rs`):
  - `list_sessions_in(grow_home, filter_cwd)` runs a lock-free `open_maintenance_server` -> `list_session_summaries().await`, keeps `SessionSummaryStatus::Ok` items with `metadata`, filters by canonicalized `cwd`, sorts descending by `updated_at_ms`.
  - `read_session_meta_in(grow_home, session_id)` uses lock-free `inspect_session(session_id).await?.view()` (zero write lock, zero `.lock` contention, works whether session is open in another terminal or closed).
  - `search_sessions_in` matches `id`/`title`/`last_prompt` from `list_sessions_in` before streaming `journal.jsonl`.
  - `load_session_trace_in` no longer reads `meta.json`; `TranscriptSnapshot::from_trace` extracts `GrowSessionMeta` directly from the latest `session:meta` record in `journal.jsonl`.
- **Atomic writes**:
  - Live session mutations (prompt submitted, model/agent/behavior/permission/goal/title changed) call `Session::update_metadata(patch, UpdateMetadataOptions::default())` on the open `Session`.
  - `RuntimeController::rename_session(session_id, title)`: if open in pool, calls `state.session.update_metadata`; otherwise opens via maintenance server (`open_session` -> `update_metadata` -> `close`), propagating `StorageError::VolumeLocked` cleanly if another process owns `.lock`.
  - `fork_session_at_point`: loads full parent metadata (from pool or lock-free `inspect_session`), builds complete child `GrowSessionMeta` (`cwd`, `forked_from`, `worktree_branch`, `worktree_path`), and passes `child_meta.to_metadata_value()` into `ForkSessionOptions.metadata`.
  - `delete_session_via_server`: reads `cwd` via `server.inspect_session(session_id)` BEFORE `server.delete_session(session_id)` so shadow-git checkpoint refs are always cleaned up.
- **Root `cwd` Authority**:
  - `build_spawn_resolver`: for `ctx.parent_conversation_id == "main"` (or `ctx.depth == 0`), always use the session's live `base_cwd` rather than stale `parent_metadata["cwd"]`. Only `depth > 0` worktree subagents propagate `parent_metadata["cwd"]`.
  - `build_root_hooks_settle_policy` & `build_root_goal_settle_policy`: pass the session's authoritative `base_cwd` directly instead of reading stale `conversation_metadata["cwd"]`.

## 2. Canonical 5D Solaris Usage Accounting
- Single parser `parse_solaris_usage_value(val: &Value) -> ParsedSolarisUsage`:
  - Reads `totals.tokens.{input, output, cacheRead, cacheWrite, reasoning, total}` and `totals.attempts` (`model_calls`).
  - Populates `PromptUsage.model_usage` from `byModel[]` (`model`, `usage.{attempts, tokens}`).
  - Populates `by_conversation: Vec<NamedUsageBreakdown>` from `byConversation[]` (`conversationId`, `usage`) and `by_purpose: Vec<NamedUsageBreakdown>` from `byPurpose[]` (`purpose`, `usage`).
- All 5 call sites (`read_prompt_usage`, Goal idle continuation, `GoalCommand::Get`, `WorkflowHostRequest::BudgetQuery`, workflow child `tokens_used`) consume this canonical parser.
- `SessionUsageResponse` carries `#[serde(default)] pub by_conversation: Vec<UsageBreakdownEntry>` and `#[serde(default)] pub by_purpose: Vec<UsageBreakdownEntry>`; `RuntimeController::session_usage_for(sid)` populates them; `status_blocks::session_usage_report_block_text` renders compact "By conversation:" and "By purpose:" tables when non-empty.

## 3. Project Trust Skills Gate & `Directive("tools": null)`
- `discover_available_skills_in_home(grow_home, cwd, cfg, project_trusted)` only passes `Some(cwd)` to `list_skills` when `project_trusted == true`; when untrusted, discovers only global `$GROW_HOME/skills` + explicit user `[skills.paths]`.
- `HooksAction::TrustProject` triggers `reconcile_from_disk` so newly trusted project skills load immediately.
- `compute_tools_directive_value(all_tool_names, effective_tools)` returns `Value::Null` when `effective_tools` equals the full static toolset (no narrowing requested) and `json!(effective_tools)` only when actually narrowed (e.g., `Plan` pre-approval, read-only agent, or CLI `--tools`/`--disallowed-tools`). Legacy `"ask_user_question"` is removed from `presets.rs`.
