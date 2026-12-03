# Proposal: Unify top-bar Goal usage formatting and fix Solaris `context_budget` projection

## Why

Two v2/v3 boundary defects show up directly in the top-right status bar:

1. **Goal status bar v2 residual**: While the ordinary v3 session usage bar renders compact metrics (`12.2M tok · 96% cache`, `≥120 tok · ~90% cache`), `goal_status_line` still uses the legacy v2 format (`66.6k tokens · 24.42% cache` / `measured cache 40.00%`) and carries two dead parameters (`_context_used`, `_active_subagent_tokens`) that cause the render loop to iterate subagents unnecessarily.
2. **Stuck `0 / <window>` context meter**: `grow-runtime`'s `read_context_info` reads `"estimatedTokens"` / `"usedTokens"` from Solaris `session.context_budget(Some("main"))`, whereas Solaris (`project_context_budget`) emits `"estimatedInputTokens"` (and `"contextTokens"` / `"softTriggerTokens"`). Consequently, the top-right context meter and `/context` snapshot always show `0` used tokens (e.g., `0 / 1.0M`, `0 / 475K`), and model/agent/behavior switches do not emit `RuntimeEvent::ContextUpdated`.

## What Changes

- Unify `goal_status_line` in `crates/codegen/pager/src/views/agent_status.rs` with `session_usage_status_line` via a shared compact cache-rate helper (`tok` unit, integer rounded percentage, `~<pct>% cache` partial/incomplete qualifier, `N/A cache` when no classified denominator), preserving narrow-screen qualifier invariants and keeping 2-decimal precision in detail overlays/blocks (`goal_detail.rs`, `status_blocks.rs`). Remove the dead `_context_used` and `_active_subagent_tokens` parameters from `goal_status_line`.
- Fix `read_context_info` in `crates/grow-runtime/src/controller.rs` via a pure `parse_solaris_context_budget` helper reading `"estimatedInputTokens"`, `"contextTokens"`, and optional `"softTriggerTokens"`, and emit `RuntimeEvent::ContextUpdated` upon model/agent/behavior binding changes.
- Add unit test coverage in `grow-runtime` and `pager` and verify with `./target/release/grow` PTY smoke tests.
