# Verification Record: `fix-header-usage-consistency-and-context-budget`

## Contract Coverage

1. **`client-surfaces` — Goal usage surfaces show measured cache-hit rates (MODIFIED)**
   - `crates/codegen/pager/src/views/agent_status.rs`: extracted shared `format_compact_cache_rate` used by both `session_usage_status_line` and `goal_status_line`. `goal_status_line` now formats tokens using `tok` (`580 tok`, `580/5k tok`, `≥580 tok`), integer rounded cache percentage (`40% cache`), `~<pct>% cache` when partially classified/incomplete/historical, and `N/A cache` when no classified input exists; dead parameters `_context_used` and `_active_subagent_tokens` removed from `goal_status_line` and its call sites (`app/agent_view/render.rs`, `replay_cmd/tree.rs`).
   - Detail overlays (`views/goal_detail.rs`) and plain-text blocks (`app/status_blocks.rs`) retain two-decimal precision (`40.00%`, `measured 40.00%`) via `goal_cache_hit_rate`.
   - Verified by `goal_status_shows_its_own_cache_rate_and_unknown_samples`, `session_usage_formats_measured_cache_independently_from_total_completeness`, `narrow_status_bar_keeps_rightmost_entries_and_bounds_hit_areas`, and existing `goal_detail`/`status_blocks` unit tests.

2. **`client-surfaces` — Header context meter projects Solaris `context_budget` `estimatedInputTokens` (ADDED)**
   - `crates/grow-runtime/src/controller.rs`: `parse_solaris_context_budget` reads Solaris's canonical `estimatedInputTokens`, `contextTokens`, and optional `softTriggerTokens` fields (computing `auto_compact_threshold_percent` via `usage_percentage_u8`). `apply_session_binding_change` immediately recomputes `read_context_info` and emits `RuntimeEvent::ContextUpdated` on model, agent, or behavior switches.
   - Verified by `parse_solaris_context_budget_reads_estimated_input_tokens_and_threshold` and live Solaris session assertions in `controller.rs` (`snap.context.used > 0`, `snap.context.total == 64_000`, and `RuntimeEvent::ContextUpdated` emitted on binding switch).

## Executed Checks

| Check | Command | Result |
| --- | --- | --- |
| `grow-runtime` unit tests | `cargo test -p grow-runtime --lib --quiet` | **92 passed**, 0 failed (2.51s) |
| `pager` unit tests | `cargo test -p pager --lib --quiet` | **6,657 passed**, 0 failed, 7 ignored (11.48s) |
| Release binary build | `cargo build --release -p cli --bin grow` | **Succeeded** (`./target/release/grow`) |
| PTY E2E smoke suite | `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke -- --ignored --test-threads=4` | **29 passed**, 0 failed, 1 filtered out (36.32s) |
| OpenSpec strict validation (pre-archive & post-archive) | `openspec validate --all --strict --no-interactive` | Passed |
