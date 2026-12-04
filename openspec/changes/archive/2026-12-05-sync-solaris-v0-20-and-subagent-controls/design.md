# Design: Upgrade Grow to `solaris-agent v0.20.0` and Restore Subagent Model & Effort Controls

## 1. Architecture Overview

`solaris-agent v0.20.0` (`c893412043979426154c8c23f4864d0142ffc351`) ships the Pre-1.0 frozen Rust SDK surface, Schema v7 native `role: "event"` records, `usage-statistics@0.4.0`, `BindingFallbackPolicy`, `conversation_delegate`, `conversation_configure`, `conversation_terminate`, and the `conversation_binding` WatchStream event. Grow's adaptation stays 100% thin and idiomatic — deleting temporary v0.16 workarounds instead of layering shims on top.

## 2. Detailed Design by Subsystem

### 2.1 Cargo & TLS Feature Gating (`Cargo.toml`, `Cargo.lock`)
- Pin `solaris-agent` to `rev = "c893412043979426154c8c23f4864d0142ffc351"` with `default-features = false, features = ["rustls-no-provider"]`.
- Preserves Grow's single `ring` TLS crypto provider (`diagnostics::tls::install_ring_provider_once()`) and guarantees zero `aws-lc-sys` / `aws-lc-rs` in `Cargo.lock`.

### 2.2 Pre-1.0 Frozen SDK API Migration (`crates/grow-runtime/src/{controller.rs,tools.rs,storage.rs}`)
1. **Inbox posting**: replace `PostEventOptions` / `session.post_event(...)` with `PostToInboxOptions` / `session.post_to_inbox(...)` across `controller.rs` (`3087`, `3179`, `7955`) and `tools.rs` (`1752`, `1770`, `1811`).
2. **Delegation & compaction options**:
   - `build_runtime_profiles`: replace `max_active_children: 16` → `max_open_children: 16`, add `allow_configure: Some(true)`.
   - `CompactionOptions`: set `max_output_tokens: None, effort: None` (explicitly preserving Solaris's adaptive 1M compaction defaults).
   - `CompactOptions` (`controller.rs:2918`): construct `CompactOptions { focus, model: compaction_model, ..CompactOptions::default() }` (preserving configured `compaction_model` on manual `/compact` while leaving `prompt`, `tools_mode`, `max_output_tokens`, `effort` defaulted).
3. **Termination & schema diagnostics**: update `child.close()` → `child.terminate()` in unit tests; map `"session-schema-unsupported"` in `storage.rs::map_runtime_storage_error` to `"session-schema-unsupported: session '{session_id}' uses an unsupported storage schema version (v7 required)"` (preserving the `"session-schema-unsupported"` token required by `transcript_projection.rs`'s fail-closed guard).
4. **Docs & CI lockstep**: update `docs/architecture/README.md` and `crates/grow-runtime/README.md` (`post_event` → `post_to_inbox`, Schema v7 `role: "event"`), update `.github/workflows/local-coordination.yml:106` in lockstep when renaming `live_runtime_target_closed_hint_and_conversation_close_slot_reclamation` → `live_runtime_target_closed_hint_and_conversation_terminate_slot_reclamation`, and update `crates/grow-runtime/tests/e2e_runtime.rs` (`:955` `"initialMessage"` → `"prompt"`, `:2629` `schema_version == 7`).

### 2.3 `usage-statistics@0.4.0` Decoding (`crates/grow-runtime/src/types.rs`)
- `parse_usage_bucket(bucket: &Value) -> PromptUsageModel`:
  - Helper `observed(tokens, key) = tokens[key]["observed"].as_u64().unwrap_or(0)` for `input`, `output`, `cacheWrite`, `reasoning`.
  - For `cached_read_tokens`: use `bucket["cache"]["hitTokens"].as_u64().or_else(|| tokens["cacheRead"]["observed"].as_u64()).unwrap_or(0)` so `cached_read_tokens` and `cache_read_known_input_tokens` (`bucket["cache"]["eligibleInputTokens"]`) stay paired over the same finalized eligible attempts (`cached <= eligible_input`, avoiding `"N/A"` cache hit rates on incomplete attempts).
  - `total = tokens["total"].as_u64().unwrap_or_else(|| input.saturating_add(output))`.
  - `attempts = bucket["attempts"].as_u64().unwrap_or(0)`.
  - `eligible_attempts = bucket["cache"]["eligibleAttempts"].as_u64().unwrap_or(0)`.
  - `cache_write_final = tokens["cacheWrite"]["finalAttempts"].as_u64().unwrap_or(0)`.
  - Set `cache_read_known_input_tokens: eligible_input`, `cache_read_unknown_calls: attempts.saturating_sub(eligible_attempts)`, `cache_write_unknown_calls: attempts.saturating_sub(cache_write_final)`.
- `parse_prompt_usage(val: &Value) -> PromptUsage`:
  - Set `usage_is_incomplete: val["totals"]["incompleteAttempts"].as_u64().unwrap_or(0) > 0`.

### 2.4 Schema v7 `role: "event"` & `delegation_assigned` Projection (`crates/grow-runtime/src/controller.rs`)
- Remove obsolete `s.synthetic` checks on `MessageSummary` (`read_timeline_catalog_indexed`, `read_prompt_history_indexed`, `read_history_meta_indexed`).
- Helper `extract_delegation_assigned_prompt(msg: &Value) -> Option<String>`:
  - Matches `msg["role"].as_str() == Some("event") && msg["event"].as_str() == Some("delegation_assigned")`.
  - Parses `msg["content"].as_str()` as JSON and extracts non-empty `parsed["prompt"].as_str()`.
- Apply consistently across all 4 child-facing read paths:
  1. `read_conversation_initial_user_prompt`: inspect `messages_page(around(0, 0, 4))` and accept the first `role == "user"` text OR `extract_delegation_assigned_prompt(m)`.
  2. `read_timeline_catalog_indexed`: for `conversation_id != "main"`, query `roles = &["user", "event"]`, retain `role == "user"` or `s.event.as_deref() == Some("delegation_assigned")`, and for `delegation_assigned` extract the prompt preview from the message payload.
  3. `read_messages_page_indexed`: for `"main"`, keep `NON_TOOL_ROLES = ["user", "assistant", "system"]`; for `conversation_id != "main"`, query `["user", "assistant", "system", "event"]` and filter out `"event"` summaries whose `s.event.as_deref() != Some("delegation_assigned")`, and in `convert_raw_positions_to_transcript` project `delegation_assigned` as `role: "user"` with `text = extracted_prompt` (preserving `index` and `created_at`).
  4. `read_all_messages_with_last_model_indexed`: filter positions strictly to `matches!(m["role"].as_str(), Some("user" | "assistant" | "system")) || (conversation_id != "main" && extract_delegation_assigned_prompt(m).is_some())`, projecting via the same `convert_raw_positions_to_transcript` (which automatically covers `storage.rs::inspect_session_transcript_via_server` and offline `grow export`!).
- Result: zero leakage of internal runtime events (`strict_mode_nudge`, `route_handoff`, `delegation_settled`, `task_board_settle_reminder`, `completion_settle_feedback`, etc.) into scrollback/export/history, while idle-spawned-then-delegated children cleanly display their opening delegated prompt and title everywhere.

### 2.5 Native `BindingFallbackPolicy::Custom` Replacing Stale-Model Bridge (`crates/grow-runtime/src/controller.rs`)
- Build `build_binding_fallback_policy(config: Arc<RwLock<RuntimeConfig>>) -> BindingFallbackPolicy`:
  - **Candidate source of truth**: resolve strictly against `ctx.live_defaults.models` AND `ctx.live_defaults.profiles.get(&ctx.profile_id)` (`allowed_models`, `default_model`) so the callback NEVER returns a model absent from the candidate/pinned Solaris surface (`400 invalid-fallback-binding` impossible!). Read `config.read()` ONLY as an optional preference hint (`cfg.subagent_model`, `cfg.default_model`) gated by membership in `ctx.live_defaults` and `allowed_models`.
  - **On `BindingFallbackReason::ModelUnavailable`**:
    - Select `replacement` by preference order (each candidate checked against `ctx.live_defaults.models` + profile `allowed_models`):
      1. Legacy `provider--variant/slug` → `provider/slug`
      2. Unique `/<slug>` match across allowed `ctx.live_defaults.models`
      3. For `ctx.conversation_id != "main"`: `cfg.subagent_model`
      4. `cfg.default_model` → `profile_defaults.default_model` → first allowed model
    - **Effort preservation** (avoiding Solaris `resolve_fallback_effort_from_supported` wiping compatible user effort): check `ctx.current_effort()` against `ctx.live_defaults.models.get(&replacement)?.reasoning_efforts`; if supported, call `.with_effort(eff)`, else `.clear_effort()`!
  - **On `BindingFallbackReason::EffortUnsupported`**:
    - Return `BindingFallbackDecision::fallback().clear_effort()` (keeps current model, cleanly clears unsupported effort without unexpectedly auto-enabling effort on single-tier models).
  - Attach via `srv_opts.binding_fallback = build_binding_fallback_policy(Arc::clone(&self.config))`.
- **Additive `known_credentials` cache for in-flight `pinned_core` turns**:
  - Remove `retained_models` from the Solaris provider/profile surface (`live_models` mirrors `cfg.models` cleanly; closed children never retain zombie provider entries).
  - Maintain an additive `known_credentials: Arc<RwLock<IndexMap<String, ResolvedModelEntry>>>` updated on `load_session` and `reconcile_from_disk_with_hint` (merging `next_cfg.models` without evicting credentials of models previously live in the session) and back `cred_resolver` with `known_credentials`, so in-flight turns pinned to `pinned_core` never fail with `401 missing-credential` if a user deletes their model from `config.toml` mid-turn.
- In `load_session`:
  - Replace the entire 250-line bridge-surface block (`controller.rs:4923–5173`) with:
    1. `let _ = s.recover().await;`
    2. Check whether `s.view()` reports `implementation.compatible == Some(false)` OR any non-closed conversation has a stale `activeBinding.model` (absent from `cfg.models`) OR an unsupported non-empty `activeBinding.effort` (not in `cfg.models[model].reasoning_efforts`); if so, call `s.rebind(None, None).await`.
    3. Read `"main"`'s authoritative post-rebind `activeBinding.{model, effort}` from `s.conversation("main").ok().and_then(|h| h.record().ok())` and sync `selected_model`, `effective_effort`, and `shared_meta` (persisting updated metadata if changed).
- In `reconcile_from_disk_with_hint`:
  - After `update_surface`, if any non-closed conversation has stale `(model, effort)` under `next_cfg.models`, attempt `let _ = state.session.rebind(None, None).await;` (ignoring `session-busy` during active turns), then sync `"main"`'s live `activeBinding.{model, effort}` into `state.current_model`, `state.current_effort`, and `state.meta` **before** broadcasting `RuntimeEvent::ModelsUpdated` so Pager never receives a deleted model ID.

### 2.6 Subagent Spawn-Time & Safe-Boundary Mid-Flight Model & Effort Control (Change D)
1. **`build_spawn_resolver` (`crates/grow-runtime/src/controller.rs`)**:
   - Lift `subagent_entries` to `Arc<RwLock<Vec<SubagentProfileSpec>>>` before `build_spawn_resolver` (sharing it with `ActiveSessionState`) so `build_spawn_resolver` reads live `config`, `live_models`, and `subagent_entries` (also deriving `isolate_worktree` and `agent_name` dynamically so hot-reloaded agents stay fresh!).
   - **Before** creating any isolated git worktree:
     - Determine `target_model_key` and `res_model: Option<String>`:
       1. If `ctx.requested_model` is `Some(req)` → `target_model_key = req`, `res_model = None` (Solaris Phase 1 already validates `req` against `profile.models.allowed`).
       2. Else if `cfg.subagent_model` is `Some(sub)` and exists in `live_models` → `target_model_key = sub`, `res_model = Some(sub)`.
       3. Else if `!ctx.parent_model.is_empty()` and exists in `live_models` → `target_model_key = ctx.parent_model`, `res_model = Some(ctx.parent_model)`.
       4. Else → `target_model_key = resolve_profile_default_model(&cfg, &live_models)`, `res_model = None`.
     - Determine `res_effort: EffortOverride`:
       1. `ctx.requested_effort == EffortOverride::Clear` → `EffortOverride::Clear`.
       2. `ctx.requested_effort == EffortOverride::Set(ref eff)` → validate `eff` against `live_models.get(&target_model_key)`'s `reasoning_efforts` upfront (if `target_model_key` is in `live_models` and unsupported, fail fast BEFORE worktree creation with `solaris_agent::Error::new("effort-not-allowed", 400).with_details(json!({ "model": target_model_key, "effort": eff, "supportedEfforts": supported }))`); return `EffortOverride::Unspecified` (confirmed against `spawn.rs:315-317`: Solaris preserves `opts.effort`).
       3. `ctx.requested_effort == EffortOverride::Unspecified`:
          - Check authored `spec.definition.effort` for `ctx.profile_id` in `subagent_entries`: if `Some(eff)` and supported by `target_model_key`, use `EffortOverride::Set(eff)`.
          - Else check `ctx.parent_effort`: if `Some(eff)` and supported by `target_model_key`, use `EffortOverride::Set(eff)`.
          - Else return `EffortOverride::Clear` (guarantees zero stale/incompatible `default_effort` or unsolicited `reasoningEffort` on non-reasoning models).
     - Attach `.with_model(...)` (when `res_model` is `Some`) and `.with_effort(...)` / `.clear_effort()` onto `SpawnResolution`.
2. **Events & WatchStream (`crates/grow-runtime/src/{events.rs,controller.rs}`)**:
   - Add `#[serde(default, skip_serializing_if = "Option::is_none")] pub effort: Option<String>` to `SubagentEntry`.
   - `build_subagent_entry_from_conv`: populate `effort` from `c.pointer("/activeBinding/effort").or_else(|| c.pointer("/binding/effort"))`.
   - `project_watch_event`:
     - Child (`cid != "main"`): refresh `SubagentUpdated` on `matches!(ev_type, "turn_started" | "conversation_state" | "conversation_binding")`.
     - Main (`cid == "main"`): handle `"conversation_binding"` — read `ev["model"]` & `ev["effort"]`, guard with `if cur_model != next_model || cur_effort != next_effort` (avoiding duplicate metadata writes and UI broadcasts on normal `/model` or `/effort` directives), then update `state.current_model`, `state.current_effort`, `state.meta` (persisted via `persist_session_metadata`), compute updated `ContextInfo`, and broadcast `RuntimeEvent::ModelsUpdated` + `RuntimeEvent::ContextUpdated`.
3. **Prompts (`crates/grow-runtime/src/presets.rs`, `crates/codegen/agent/prompts/audience/primary.md`, `crates/codegen/agent/src/prompt/{template.rs,context.rs}`)**:
   - Add `pub fn render_available_models_section(models: &IndexMap<String, ResolvedModelEntry>) -> String` outputting a deterministic, sorted markdown list of configured `cfg.models` with their supported `reasoningEfforts`.
   - Wire `available_models_section` into `build_session_prompt_catalog_in`, `render_orchestrator_system_prompt`, `render_agent_system_prompt_with_rules` (for `PromptAudience::Primary` only), and all 3 on-demand render sites in `controller.rs` (`4107`, `4857/4864`, `6799/6806`).
   - Rebuild `primary_presets` in `reconcile_from_disk_with_hint` whenever `changed_domains.contains(&ConfigDomain::Models) || agents_changed || skills_changed`.
   - Update `<conversation_coordination>` in `primary.md` and `presets.rs` (`render_orchestrator_system_prompt`, `behavior_overlay_prompt(Orchestrator)`) to teach `conversation_spawn(prompt?, model?, effort?)` (noting to pass `model` explicitly whenever setting an explicit `effort` on a non-default model due to Solaris Phase-1 preflight), `conversation_configure(targetId, model?, effort?)`, `conversation_delegate(targetId, prompt, artifactRefs?)`, `conversation_send(autoWake?)`, and `conversation_terminate` (`maxOpenChildren`).
4. **Pager UI (`crates/codegen/pager/src/`)**:
   - `app/subagent.rs`: wire `SubagentInfo::from_runtime_entry` `reasoning_effort` via `entry.effort.as_deref().and_then(grow_runtime::config::parse_reasoning_effort)`.
   - `app/runtime_handler.rs`:
     - In `ensure_child_subagent_inner`: when `entry_hint.is_some()` (never on placeholder `entry_hint.is_none()` events), unconditionally sync `info.reasoning_effort` (including clearing to `None`, setting `meta_changed = true`), and on BOTH initial `child_view` creation and live `SubagentUpdated`, set `child_view.session.models.current = Some(ModelId::new(model_str))` (when `info.model` is present) AND unconditionally assign `child_view.session.models.reasoning_effort = info.reasoning_effort` **after** any model update (never falling back to catalog meta so `sync_child_control_projection` on child view open never clobbers `None` back to parent/catalog effort!).
     - In `format_child_tool_activity`: `"conversation_terminate" => "Terminating conversation"`, `"conversation_configure" => "Configuring conversation"`, `"conversation_delegate" => "Delegating to conversation"`.
   - `stream/tracker.rs`:
     - `system_tool_activity_description`: `"conversation_terminate"` (`"Terminating {target}"`), `"conversation_configure"` (`"Configuring {target}"`), `"conversation_delegate"` (`"Delegating to {target}"`).
     - `communication_input` / `communication_status` / `communication_details`: read boolean `autoWake` directly from `tc.raw_input` (`v.get("autoWake").and_then(Value::as_bool)`) instead of string-only `extract_raw_field(..., "wakeMode")`, removing the obsolete `wake_mode == Some("steer")` branch and formatting `Auto wake: true/false`.
     - `system_control_tool_call_to_block`:
       - `"conversation_terminate"` → `"Terminate conversation → {target}"` (`Terminating` / `Terminated` / `Cancelled` / `Failed`).
       - `"conversation_configure"` → `"Configure conversation → {target}"`, inspecting raw JSON `raw_input.get("effort")` (`Some(Value::Null)` → `"effort: off"`, `Some(Value::String(s))` → `"effort: {s}"`, `None` omitted) alongside `model`, summary `"Configuring"` / `"Applied"` (`applied == "immediate"`) / `"Queued (next boundary)"` (`applied == "queued"`) / `"Cancelled"` / `"Failed"`, with `.with_system_action()` and `.with_target_conversation_id(target_id)`.
       - `"conversation_delegate"` → `"Delegate to conversation → {target}"`, summary `"Delegating"` / `"Running"` / `"Queued"` / `"Cancelled"` / `"Failed"`, with `.with_system_action()` and `.with_target_conversation_id(target_id)`.
   - `views/dashboard/peek.rs`: classify `"Terminate conversation"`, `"Configure conversation"`, and `"Delegate to conversation"` alongside `"Cancel conversation"`.
   - `scrollback/blocks/tool/other.rs` & `app/subagent.rs`: refresh doc comments.
   - `scripts/test_cli_smoke.py`: update `conversation_spawn` from `initialMessage` → `prompt`.
   - `openspec/backlog.md`: remove resolved `compaction_plan_schema` OpenAI `strict: true` item.

## 3. Verification Plan

1. **Unit & Integration Tests**:
   - `grow-runtime`:
     - `types::tests`: `usage-statistics@0.4.0` structured metrics + `cache.eligibleInputTokens`/`eligibleAttempts` + `incompleteAttempts > 0`.
     - `controller::tests`: update `live_runtime_target_closed_hint_and_conversation_close_slot_reclamation` → `conversation_terminate` + `maxOpenChildren`; verify stale-model reopen healing (Session A + Session B closed child) natively via `BindingFallbackPolicy::Custom`; add live test for spawn-time `model`/`effort` inheritance (after `/model` switch), explicit `model`/`effort` & `effort: null`, fast-fail `400 effort-not-allowed`, mid-flight `conversation_configure` (`applied: "queued"` on active child switching wire model/effort at boundary + `applied: "immediate"` on idle child) emitting `SubagentUpdated` with updated `model` + `effort`, and `conversation_delegate` on an idle-spawned child projecting `delegation_assigned` prompt.
     - `presets::tests` & `agent` tests: verify primary & Orchestrator prompts disclose `## Available Models & Reasoning Efforts` and v0.20.0 tools (`conversation_configure`, `conversation_delegate`, `conversation_terminate`, `autoWake`) with zero pre-v0.20 names.
   - `pager`:
     - `SubagentInfo::from_runtime_entry` & `SubagentUpdated` live `reasoning_effort` sync (including clearing to `None` on `child_view.session.models.reasoning_effort`).
     - `tracker.rs` rendering & activity labels for `conversation_terminate`, `conversation_configure` (including `effort: null` → `"effort: off"` and `immediate` vs `queued`), `conversation_delegate`, and `conversation_send(autoWake)`.
     - `peek.rs` classification and `runtime_handler.rs` child activity labels.
2. **Full Local CI Mirror**:
   - All 27 `--lib` workspace crates, `cli --bin grow`, `grow-runtime --test e2e_runtime`, `crash-handler --test ownership`, `pager --test settings_e2e`, `scripts/tests`, `python3 -O scripts/test_cli_smoke.py --binary target/debug/grow`, `cargo tree` verifying zero `aws-lc-sys`, all 20 PTY regressions, and `openspec validate --all --strict --no-interactive`.
