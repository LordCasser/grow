# Proposal: Redesign `Delegated` and long user prompt folding and fix sticky-header clipping

## Why

Two issues make folded prompts look broken or cluttered in live subagent and main views:

1. **Sticky-header hard clipping**: `EntryRenderer::estimate_content_lines` estimates every collapsed foldable entry as 1 line, under-sizing unmeasured collapsed `UserPromptBlock`s (`4` rows instead of `6` for delegated prompts, `3` instead of `5` for ordinary prompts). When scrolled past as a pinned sticky header, `UserPromptBlock::output` also ignores `ctx.max_lines`, so `render_entry_with_ctx_static` slices off the bottom lines mid-sentence along with the `(+N lines)` indicator and bottom padding.
2. **Cluttered fold presentation & inaccurate counts**: Collapsed `Delegated` prompts currently render 6 rows (vpad + header + 3 full wrapped walls of text + vpad) with no `▸`/`▾` disclosure indicator, and both delegated and ordinary prompts append ` … (+N lines)` onto the end of the last text line (chopping CJK words mid-phrase) while mixing wrapped visual line counts with raw unwrapped logical line counts.

## What Changes

- Make collapsed `Delegated` `UserPromptBlock`s compact (**2 content lines** / 4 rows with vpad):
  - Header carries a width-aware disclosure glyph (`▸` when collapsed with hidden lines, `▾` when expanded and foldable, `↳` when non-foldable) and places `· +N line(s)` cleanly in the header when collapsed.
  - Body shows a clean 1-line preview (with a subtle 1-column dim `…` only when that preview line itself soft-wrapped mid-paragraph).
- Unify ordinary long `UserPromptBlock` folding (`> 3` visual lines):
  - Collapsed mode renders up to 2 clean body preview lines plus a dedicated muted `  ▸ +N line(s)` disclosure row (total 3 content lines, 5 rows with vpad), avoiding inline `(+N lines)` collisions at the end of body lines; expanded foldable prompts show a matching `  ▾ Collapse` disclosure row (`Selectable::None`, excluded from copy/selection).
- Compute exact hidden visual line counts from wrapped lines at the render width.
- Honor `ctx.max_lines` in `UserPromptBlock::output` (and align `render_sticky_header` vpad calculation when `render_height < 3`) and fix `EntryRenderer::estimate_content_lines` so unmeasured collapsed `UserPromptBlock`s match their exact rendered height and never clip in sticky headers.
