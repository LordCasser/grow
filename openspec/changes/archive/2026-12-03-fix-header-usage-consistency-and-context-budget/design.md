# Design: Unify top-bar Goal usage formatting and fix Solaris `context_budget` projection

## 1. Shared compact status-bar cache formatter (`pager`)

Both `session_usage_status_line` and `goal_status_line` occupy the exact same top-right status slot in `AgentStatusBar`:

- Introduce a single private helper `format_compact_cache_rate(cached: u64, measured_input: u64, upper_bound_input: Option<u64>, partial: bool) -> String` in `crates/codegen/pager/src/views/agent_status.rs`:
  - Returns `"N/A cache"` when `measured_input == 0`, `cached > measured_input`, or `upper_bound_input.is_some_and(|u| measured_input > u)`.
  - Computes integer rounded percentage `((cached as f64 / measured_input as f64) * 100.0).round() as u64`.
  - Returns `"~{pct}% cache"` when `partial` is true, else `"{pct}% cache"`.
- Update `goal_status_line` to:
  - Use `tok` (matching `session_usage_status_line`): `"{lower_bound}{tokens_str}/{budget_str} tok"` (budgeted) or `"{lower_bound}{tokens_str} tok"` (unbudgeted).
  - Use `format_compact_cache_rate` with `measured_input = cached.checked_add(uncached)` (overflow falls back to `"N/A cache"`) and `partial = goal.usage_incomplete || historical || goal.usage_breakdown.unclassified_input_tokens > 0`.
  - Drop unused parameters `_context_used` and `_active_subagent_tokens`, simplifying call sites in `app/agent_view/render.rs` and `replay_cmd/tree.rs`.
- Detail overlays (`views/goal_detail.rs`) and plain-text detail blocks (`app/status_blocks.rs`) continue calling `goal_cache_hit_rate` for full 2-decimal precision (`40.00%`, `measured 40.00%`).
- Narrow-screen clipping invariant: because `~` immediately precedes `{pct}%` (`~90% cache`) and `AgentStatusBar::render` clips the leftmost visible entry from the right, any rendered `%` is guaranteed to have its `~` qualifier rendered to its left.

## 2. Solaris `context_budget` parsing and live emission (`grow-runtime`)

- Extract pure `parse_solaris_context_budget(budget: &Value) -> ContextInfo` in `crates/grow-runtime/src/controller.rs`:
  - `used`: `budget.get("estimatedInputTokens").and_then(Value::as_u64).unwrap_or(0)` (matching `solaris-agent/rust/src/observation/views.rs::project_context_budget`).
  - `total`: `budget.get("contextTokens").and_then(Value::as_u64).unwrap_or(200_000)`.
  - When `softTriggerTokens` is present and `total > 0`, compute `auto_compact_threshold_percent = client_support::tokens::usage_percentage_u8(soft_trigger, total).clamp(1, 100)`.
- `read_context_info(session)` delegates directly to `parse_solaris_context_budget`.
- In `apply_session_binding_change`, whenever model, agent, or behavior changes, immediately recompute `read_context_info(&state.session)`, update `state.gate.last_published_context_tokens`, and emit `RuntimeEvent::ContextUpdated(ctx)` so the top-right context window (`used / total`) updates without waiting for the next turn.
