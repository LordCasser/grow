# Verification Record: `sync-solaris-v0-20-and-subagent-controls`

## Summary

Upgraded `solaris-agent` to `v0.20.0` (`c893412043979426154c8c23f4864d0142ffc351`, `default-features = false, features = ["rustls-no-provider"]`, zero `aws-lc-sys`), migrated all Pre-1.0 frozen SDK APIs and Schema v7 `role: "event"` / `usage-statistics@0.4.0` contracts, replaced the temporary 250-line stale-model bridge with native `BindingFallbackPolicy::Custom` + additive `known_credentials`, restored Grow-side Change D (spawn-time `model`/`effort` inheritance & overrides + mid-flight safe-boundary `conversation_configure` + live Pager synchronization), and aligned prompts, CI workflows, smoke scripts, and docs.

## Independent Adversarial Reviews

1. **Adversarial Plan Review** (`software-architect`, `1ae40618-458e-4132-a805-67dad4c6b835`): identified 6 Blocking (B1–B6), 6 Important (I1–I6), and 1 Minor finding; all incorporated into `proposal.md`, `design.md`, and `tasks.md` prior to implementation.
2. **Adversarial Code Review** (`software-architect`, `77513958-b66d-4ed7-bf42-083df7fbe37d`):
   - Initial review flagged 1 Blocking (B1: Pager `RuntimeEvent::ModelsUpdated` effort/model sync & multi-tab routing + per-session `reconcile_from_disk_with_hint` scoped broadcast), 3 Important (I1: `specs/session-timeline/spec.md` & `types.rs` incomplete-attempt fixture alignment; I2: `build_spawn_resolver` pre-worktree redirect validation coverage; I3: `rewind_session_with_mode_for` binding sync), and 4 Minor nits.
   - All findings resolved and re-verified; final re-review verdict: **LGTM**.

## Automated Verification Evidence

| Check | Scope | Result |
| --- | --- | --- |
| `cargo tree -p grow-runtime -i aws-lc-sys` | Pure-Rust TLS (`ring`) invariant | Passed (0 matches) |
| `openspec validate --all --strict --no-interactive` | OpenSpec strict validation | Passed (18/18) |
| `python3 -m unittest discover -s scripts/tests -v` | Exact Cargo runner & release workflow contracts | Passed (43 tests, 1 OHOS container skip) |
| `cargo test --locked --lib` (all 27 `core-regression.yml` crates) | Workspace unit tests (`grow-runtime` 108, `pager` 6633, `agent`, `tools`, etc.) | Passed (0 failures) |
| `cargo test --locked -p cli --bin grow` | CLI binary tests | Passed (2/2) |
| `cargo test --locked -p grow-runtime --test e2e_runtime` | End-to-end runtime tests | Passed (20/20) |
| `cargo test --locked -p crash-handler --test ownership` | Crash handler ownership tests | Passed |
| `cargo test --locked -p pager --test settings_e2e` | Settings UI integration tests | Passed (236/236) |
| `cargo build --locked -p cli --bin grow` + `python3 -O scripts/test_cli_smoke.py --binary target/debug/grow` | Production binary smoke (`--version`, `doctor`, `-p` + `conversation_spawn(prompt)` + `conversation_observe`, `sessions list`, `--resume`, `export`) | Passed (6/6) |
| `local-coordination.yml` exact tests | 8 exact runtime/e2e tests (including `live_runtime_target_closed_hint_and_conversation_terminate_slot_reclamation`) + `pager`/`pager-minimal` coordination suites | Passed |
| `windows-session-storage.yml` exact tests | 14 exact session storage & atomic publication tests | Passed |
| `core-regression.yml` PTY regressions | All 20 PTY tests against built `target/debug/grow` | Passed (20/20) |

## Key New & Updated Test Coverage

- `grow-runtime::types::tests::parses_canonical_solaris_five_dimensional_usage`: Solaris v0.20.0 `usage-statistics@0.4.0` structured observed counters, `cache.hitTokens` paired with `cache.eligibleInputTokens`, `tokens.cacheWrite.finalAttempts`, `tokens.total: null` fallback when `incompleteAttempts > 0`, and `observed: null`.
- `grow-runtime::controller::tests::load_session_heals_stale_model_bindings_for_main_and_closed_children`: native `BindingFallbackPolicy::Custom` healing, `ReasoningEffort::Max` preservation, closed child immutability, zero zombie bridge entries.
- `grow-runtime::controller::tests::live_runtime_target_closed_hint_and_conversation_terminate_slot_reclamation`: `conversation_terminate`, `conversation_configure`, `conversation_delegate` mounted on root and absent on leaf profiles (`explore`, `coder`).
- `grow-runtime::controller::tests::live_runtime_subagent_spawn_inheritance_overrides_and_midflight_configure`: prompt model/effort catalog disclosure, live parent model+effort inheritance, explicit override & `effort: null`, Phase 1 + `build_spawn_resolver` pre-worktree redirect `effort-not-allowed`, active queued mid-flight `conversation_configure` switching wire model/effort at safe step boundary, idle immediate `conversation_configure` clearing effort to `None`, and live `SubagentUpdated` emission.
- `grow-runtime::controller::tests::live_runtime_idle_spawn_and_conversation_delegate_projects_delegation_assigned_prompt`: idle `conversation_spawn` without `prompt` + `conversation_delegate` projecting Schema v7 `delegation_assigned` prompt across initial prompt, paginated history, timeline catalog, and offline export while filtering all internal `role: "event"` records.
- `pager::app::runtime_handler::tests::subagent_updated_syncs_and_clears_reasoning_effort_across_child_view_open`: live child effort sync, placeholder event preservation, clearing to `None` across `sync_child_control_projection`.
- `pager::app::runtime_handler::tests::session_scoped_models_updated_syncs_effort_fallback_and_isolates_tabs`: session-scoped `ModelsUpdated` effort preservation, `EffortUnsupported` clearing, available-model switching, multi-tab isolation, and unscoped catalog shrink clamping.
- `pager::stream::tracker::tests::solaris_system_tools_and_canonical_mcp_tools_classify_without_v2_variants`: `conversation_terminate`, `conversation_configure` (`queued` / `immediate` / `effort: null` → `"effort: off"` / live `retarget_conversation_label`), `conversation_delegate`, and `conversation_send(autoWake: bool)`.
