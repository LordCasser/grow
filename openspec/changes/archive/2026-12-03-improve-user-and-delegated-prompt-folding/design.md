# Design: Unified `UserPromptBlock` folding & sticky-header budget compliance

## 1. Exact visual wrapping & budget enforcement (`scrollback/blocks/user.rs`)

- Define `pub(crate) const COLLAPSED_MAX_LINES: usize = 3;` (ordinary collapsed prompt total content lines) and `const DELEGATED_COLLAPSED_BODY_LINES: usize = 1;` (delegated collapsed prompt = 1 header + 1 body preview = 2 content lines, 4 rows with vpad).
- Update `UserPromptBlock::is_foldable()`:
  - Uses `DELEGATED_COLLAPSED_BODY_LINES` (`1`) for delegated prompts and `COLLAPSED_MAX_LINES` (`3`) for ordinary prompts.
- In `UserPromptBlock::output(ctx)`:
  - Compute `mode_cap`:
    - `DisplayMode::Expanded` → `None`
    - `DisplayMode::Collapsed | DisplayMode::Truncated` → `Some(1 + DELEGATED_COLLAPSED_BODY_LINES)` (`2`) when delegated, else `Some(COLLAPSED_MAX_LINES)` (`3`).
  - Intersect with `ctx.max_lines.map(|n| usize::from(n.max(1)))` so `output.lines.len() <= effective_max_lines` ALWAYS holds (preventing sticky-header clipping under gradual collapse or short viewports).
- Wrap all logical lines into visual `WrappedBodyLine` items (preserving `link_source`, `joiner`, `Selectable::Spans`, and `has_more_in_logical_line`).
  - **Delegated prompt**:
    - Header consumes 1 row; `body_budget = effective_max_lines.map(|m| m.saturating_sub(1))`.
    - `hidden = total_body_lines.saturating_sub(kept_body_lines)`.
    - Header glyph: `disclosure_closed()` (`▸`) when `hidden > 0`, `disclosure_open()` (`▾`) when expanded and `self.is_foldable()`, else `↳`.
    - When `hidden > 0`, header appends ` · +{hidden} line(s)` in dim style; width-aware header layout shortens `namespace/agent` to `agent` and truncates middle metadata if needed so `▸ Delegated` and `· +{hidden} lines` stay intact on narrow widths.
    - When `kept_body_lines > 0` and the last kept body line soft-wrapped within its logical paragraph (`has_more_in_logical_line`), append a 1-column dim `…` (trimming at most 1 column if needed so `width` is respected, excluded from `Selectable::Spans`).
  - **Ordinary prompt**:
    - When `effective_max_lines == Some(budget)` and `total_body_lines > budget`:
      - If `budget >= 2`: keep `body_keep = budget - 1` body lines (subtle 1-column dim `…` only if the last kept line soft-wrapped mid-paragraph) + 1 dedicated `Selectable::None` muted footer row `"{indent}{▸} +{hidden} line(s)"` where `hidden = total_body_lines - body_keep`.
      - If `budget == 1`: render 1 body line truncated cleanly within `width` with dim `" …"`.
    - When expanded (`ctx.mode == DisplayMode::Expanded`, `effective_max_lines.is_none()`) and `self.is_foldable()` and `total_body_lines > COLLAPSED_MAX_LINES`: append a `Selectable::None` muted footer row `"{indent}{▾} Collapse"`.

## 2. Accurate collapsed estimate & sticky vpad parity (`entry_renderer.rs`, `scrollback_pane.rs`)

- In `EntryRenderer::estimate_content_lines`:
  - For collapsed foldable ordinary `UserPromptBlock` (`delegated_from.is_none()`), return `self.entry.estimate_source_lines(content_width).min(COLLAPSED_MAX_LINES as u16)` (up to 3 content lines + 2 vpad = 5 rows, matching actual collapsed height).
  - For collapsed foldable delegated `UserPromptBlock`, `1` body line + `estimate_extra_rows()` (`1` header) + `2` vpad = `4` rows, matching actual collapsed height exactly.
- In `scrollback_pane.rs::render_sticky_header`:
  - Compute `let use_vpad = has_vpad && render_height >= 3;` matching `render_entry_with_ctx_static` so `content_lines` never underflows to `0` on tiny viewports.
