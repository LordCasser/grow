# Verification Record: `improve-user-and-delegated-prompt-folding`

## Contract Coverage

1. **`client-surfaces` — Parent-to-subagent initial prompt renders as a distinct delegated prompt block (MODIFIED)**
   - `crates/codegen/pager/src/scrollback/blocks/user.rs`: multi-line delegated prompts default to a compact 2-line collapsed layout (`DELEGATED_COLLAPSED_BODY_LINES = 1`, total 4 rows with vpad matching `MIN_PINNED_HEIGHT`). The header displays a width-aware disclosure glyph (`▸` when collapsed with hidden lines, `▾` when expanded and foldable, `↳` when non-foldable) and places `· +N line(s)` cleanly in the header; on narrow widths it shortens `namespace/agent` to `agent` and clips middle metadata while preserving both `▸ Delegated` and `+N lines`. The 1-line body preview only adds a 1-column dim `…` when that preview line itself soft-wrapped mid-paragraph.
   - Verified by `delegated_prompt_renders_compact_two_line_collapse_and_disclosure_glyphs` and `delegated_header_clamps_gracefully_and_preserves_fold_count_on_narrow_width`.

2. **`client-surfaces` — Prompt folding honors sticky-header height budgets with disclosure indicators and accurate visual line counts (ADDED)**
   - `crates/codegen/pager/src/scrollback/blocks/user.rs`: `UserPromptBlock::output` honors `ctx.max_lines` for both delegated and ordinary prompts; hidden counts are computed from exact wrapped visual lines at the current width; ordinary long prompts render up to 2 clean body preview lines + a non-selectable muted `▸ +N line(s)` disclosure row when collapsed (or 1 body line + footer at `max_lines = Some(2)`), and a matching non-selectable `▾ Collapse` disclosure row when expanded.
   - `crates/codegen/pager/src/scrollback/wrappers/entry_renderer.rs`: `estimate_content_lines` uses `UserPromptBlock::collapsed_body_line_cap()` so lazily estimated collapsed delegated (`4` rows) and ordinary (`5` rows) prompts match their exact rendered height and never under-size pinned sticky headers.
   - `crates/codegen/pager/src/scrollback/scrollback_pane.rs`: `render_sticky_header` aligns vpad reservation (`has_vpad && render_height >= 3`) with `render_entry_with_ctx_static`.
   - Verified by `test_truncation_uses_disclosure_footer_and_clean_ellipsis`, `test_ellipsis_fits_within_width`, `test_multiline_truncated`, `prompt_output_honors_sticky_max_lines_and_counts_wrapped_visual_lines_accurately`, `collapsed_user_and_delegated_estimates_match_exact_desired_height_for_sticky_headers`, and `overlay_source_columns_are_not_limited_to_terminal_u16`.

## Executed Checks

| Check | Command | Result |
| --- | --- | --- |
| `pager` unit tests | `cargo test -p pager --lib --quiet` | **6,660 passed**, 0 failed, 7 ignored (11.18s) |
| Release binary build | `cargo build --release -p cli --bin grow` | **Succeeded** (`./target/release/grow`) |
| PTY E2E smoke suite | `PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke -- --ignored --test-threads=4` | **29 passed**, 0 failed, 1 filtered out (36.16s) |
| OpenSpec strict validation (pre-archive & post-archive) | `openspec validate --all --strict --no-interactive` | Passed |
