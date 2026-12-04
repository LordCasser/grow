# Change: Upgrade Grow to `solaris-agent v0.20.0` and Restore Subagent Model & Effort Controls

## Why

Grow currently pins `solaris-agent v0.16.0` (`86bff9e9`). Upstream `solaris-agent` has now shipped `v0.20.0` (`c8934120`), delivering:
1. **Pre-1.0 frozen public APIs & Schema v7** (`conversation_terminate`, `conversation_delegate`, `conversation_spawn(prompt?, model?, effort?)`, `conversation_send(autoWake?)`, `post_to_inbox`, `max_open_children`, `EffortOverride::Unspecified`, native `role: "event"` replacing `synthetic: true` tool pairs, `usage-statistics@0.4.0` structured metric buckets, `BindingFallbackPolicy`, `conversation_binding` WatchStream event, 1M compaction hardening with OpenAI `strict: true` schema, and opt-in `rustls-no-provider`).
2. **All Solaris-side primitives required to restore Grow's missing subagent model/effort controls**: spawn-time `model` + `effort` (`SpawnResolveContext` / `SpawnResolution`), mid-flight safe-boundary `conversation_configure(targetId, model?, effort?)` (gated by `DelegationOptions.allow_configure: Some(true)`), and live `conversation_binding` events.

Upgrading Grow cleanly onto `v0.20.0` completes the final SDK/feature milestone required before releasing Grow `v3.0.0`.

## What Changes

- **SDK upgrade & Pre-1.0 API migration (`Cargo.toml`, `Cargo.lock`, `grow-runtime`, `agent`, `pager`, `scripts/test_cli_smoke.py`)**:
  - Pin `solaris-agent` to `c893412043979426154c8c23f4864d0142ffc351` (`v0.20.0`) with `default-features = false, features = ["rustls-no-provider"]` (preserving `ring` TLS and zero `aws-lc-sys`).
  - Migrate `PostEventOptions` / `post_event` → `PostToInboxOptions` / `post_to_inbox`, `DelegationOptions.max_active_children` → `max_open_children` (+ `allow_configure: Some(true)`), `CompactionOptions` / `CompactOptions` fields, `ConversationHandle::close` → `terminate`, `conversation_close` → `conversation_terminate`, `conversation_spawn(initialMessage)` → `prompt`, and `conversation_send(wakeMode)` → `autoWake`.
  - Adapt `usage-statistics@0.4.0` decoding in `crates/grow-runtime/src/types.rs` (`tokens[dim]["observed"]`, `cache.eligibleInputTokens`/`eligibleAttempts`, `incompleteAttempts` → `usage_is_incomplete`) so token accounting and cache hit-rate reporting never silently zero out.
  - Adapt Schema v7 `role: "event"` across history/timeline/export pipelines: drop removed `MessageSummary.synthetic`, filter non-transcript `role: "event"` records in `read_all_messages_with_last_model_indexed`, and project `delegation_assigned` (`role: "event"`) prompts for child conversations in `read_conversation_initial_user_prompt`, `read_messages_page_indexed`, and `read_all_messages_with_last_model_indexed` so idle-spawned-then-delegated children retain their task title and visible opening prompt.
  - Replace the 250-line temporary bridge-surface stale-model reopen workaround in `controller.rs` with Solaris's native `AgentServerOptions::with_binding_fallback(BindingFallbackPolicy::custom(...))`, sync `"main"` on `conversation_binding` watch events, and surface a clear `session-schema-unsupported` diagnostic in `storage.rs`.
- **Restore subagent spawn-time & mid-flight safe-boundary `model` / `effort` control + `conversation_delegate` UI & prompt alignment**:
  - Wire live `parent_model` / `parent_effort` inheritance (respecting explicit `requested_model` / `requested_effort`, configured `subagent_model`, and authored agent frontmatter `effort`, validating explicit effort before worktree creation) in `build_spawn_resolver`.
  - Disclose configured `cfg.models` (`provider/model` keys + supported `reasoningEfforts`) and document `conversation_spawn`, `conversation_configure`, `conversation_delegate`, `conversation_send(autoWake)`, and `conversation_terminate` across primary and Orchestrator prompts (rebuilding `primary_presets` on `ConfigDomain::Models` hot-reload).
  - Add `effort: Option<String>` to `SubagentEntry`, refresh `SubagentUpdated` on `conversation_binding`, sync Pager `SubagentInfo.reasoning_effort` and `child_view.session.models.reasoning_effort` live (including clearing to `None`), and render `conversation_terminate`, `conversation_configure`, and `conversation_delegate` across Pager scrollback, activity labels, and dashboard peek.
- **Backlog cleanup**: remove the resolved `compaction_plan_schema` OpenAI `strict: true` debt from `openspec/backlog.md`.

## Impact

- Affected specs: `local-coordination`, `session-timeline`.
- Affected crates/files: `Cargo.toml`, `Cargo.lock`, `crates/grow-runtime/`, `crates/codegen/agent/`, `crates/codegen/pager/`, `.github/workflows/local-coordination.yml`, `scripts/test_cli_smoke.py`, `docs/architecture/README.md`, `crates/grow-runtime/README.md`, `openspec/backlog.md`.
