# Design: Active Session TUI UX Upgrade

## Visual Restraint Principles

1. **Neutral grayscale hierarchy first**: Primary interactive labels, leader hotkeys, focused borders, `VIM` badge, code block language headers, and active timeline ticks use `text_primary` / `text_secondary` weight and luminance steps rather than rainbow accents.
2. **Semantic color discipline**: Chromatic accents stay strictly semantic (`accent_error` for failures/destructive actions, `accent_success` for insertions/verified success, `accent_plan` exclusively for Plan mode, `accent_model` for active model, `warning` for retries/auto-approve, `accent_assistant` for live AI streaming spinner/cursor).
3. **Minimal chrome, zero layout jump**: Remove the prompt top-border session title; keep the native minimal centered `▼` scroll-to-bottom marker without bordered pills; keep picker/modal selection highlighted by row background and text weight only without prepending shifting triangles.

## Key Technical Decisions

### Wave 1
- **History window banners (`app/agent_view/render.rs`)**:
  - Guard empty-state World Tree logo on `!self.history_latest_pending && !self.is_loading_history()`; render a centered `Loading session history…` line with animated spinner while initial page load is pending.
  - When `self.history_window.has_older` (or older page fetch in flight), paint a subtle 1-row top indicator inside the scrollback top margin/row (`↑ Loading older turns…` / `↑ Older turns above`) without shifting mouse hit-test invariants unexpectedly.
  - Wire scroll-to-bottom `▼` visibility to `(!self.scrollback.at_bottom() || self.history_window.has_newer)` and paint it cleanly even when `prompt_gap == 0` (by drawing onto the bottom-most scrollback row / after prompt when no gap row exists, updating hit-test rect symmetrically).
- **Diff wrapping (`scrollback/blocks/tool/edit.rs`)**:
  - Replace the flat-text fallback in `assemble_diff_line_outputs` with span-preserving display-width wrapping (`UnicodeWidthChar::width`) so syntect/hunk `Span` styles survive line breaks and CJK characters never overflow.
  - Render explicit `+`/`-`/` ` signs in single-column diff gutters and `↪` (via `glyphs`) on wrapped continuation rows.
- **Session error events (`scrollback/blocks/session_event.rs`)**:
  - Classify `TurnFailed`, `RetryFailed`, `ModelUnavailable` as `accent_error` rail + `glyphs::ballot_x()`; `TurnHalted` as `warning` rail.
- **Focused prompt placeholders (`views/prompt_widget/mod.rs`)**:
  - Allow empty-buffer placeholders to render even when `style.focused` is true (keeping cursor at column 0 over dimmed placeholder text).

### Wave 2
- **Chrome trimming**:
  - `views/agent.rs` / `app/agent_view/render.rs`: avoid double gap around `turn_status` (keep gap above `turn_status`, set `prompt_gap = 0` when `turn_status` is shown so 1-row status costs 2 rows instead of 3).
  - `app/root/mod.rs` + `views/dashboard/render.rs`: when `in_dashboard_overlay`, eliminate the extra blank top padding between the dashboard session bar and `AgentView` content and avoid duplicating the session title.
  - `views/agent_status.rs`: format inline session usage concisely (`1.5M tok · 90% cache`) while keeping detailed breakdown in `/usage`.
- **Footer shortcuts & `Ctrl+X` leader (`views/agent.rs`, `app/agent_view/render.rs`, `app/agent_view/input.rs`, `actions/defaults.rs`)**:
  - Surface compact high-value prompt-focus hints (`Ctrl+X commands`, `Ctrl+\ dashboard`, `Ctrl+P palette`, `Tab scroll`, `? help`) prioritized so narrow terminals degrade cleanly.
  - Render `Ctrl+X` leader strip borderless in 2 rows using bold `text_primary` keys + `text_secondary`/`gray_bright` labels (only `D` subtly tinted `accent_error`):
    - Row 1: `M Model · A Agent · E Effort · P Permission · B Behavior`
    - Row 2: `F Fork · T Trajectory · / Find │ X Stop · C Close · D Delete · Esc Cancel`
  - Wire `F` → `/fork` (`Action::ForkSession` / slash dispatch), `T` → `Action::OpenTrajectory`, `/` → scrollback search mode (providing direct keyboard search even in non-Vim mode).
- **Modal & focus unification**:
  - `views/modal_window.rs`: use `BorderType::Rounded` + backdrop dim (`dim_area`).
  - `pager-render/src/render/color.rs`: update `dim_area` to blend BOTH `fg` and non-base `bg` toward `theme.bg_base` so saturated diff/user stripes recede behind overlays.
  - `views/file_search/line_viewer.rs` + `app/agent_view/render.rs`: pass `!plan_prompt_focused` into `render_line_viewer` to dim the preview frame when commenting in the prompt.

### Wave 3
- **Stream polish**:
  - `scrollback/blocks/markdown_content.rs` / `theme/md_style.rs`: display subtle language header on fenced code blocks (`gray_bright`) instead of hiding `code_language`.
  - `scrollback/blocks/agent.rs`: append a subtle animated streaming cursor glyph at the end of actively streaming assistant prose (`ctx.is_running`).
  - `scrollback/scrollback_pane.rs`, `blocks/user.rs`, `blocks/tool/read.rs`, `blocks/subagent.rs`: show static dim `▸` on collapsible rows at rest, include `+N lines` counts on truncated read/user blocks, and normalize `SubagentBlock` header casing.
- **Themes, contrast & composer details**:
  - Calibrate `GrowDay` (`gray_dim`, `paste_dim`, `prompt_border_active`, hover/visual surfaces) and `GrowNight` (`gray_dim`, `paste_dim`, `prompt_border_active`) for comfortable readability and clear focused vs unfocused separation without introducing purple/noisy borders.
  - Add `"oscura-midnight" => "Oscura Midnight"` in `theme/mod.rs`.
  - Remove `PromptStyle.title` rendering on the main `AgentView` prompt border; add subtle `VIM` indicator on the prompt bottom-left border when `vim_mode` is enabled; fix missing `·` before `multiline`; fix `permission_view` `← →` arrow styling to use bold `text_primary`.
- **Pointer feedback & cleanup**:
  - Extend OSC 22 `SetPointerCursor` in `app/agent_view/render.rs` to cover all hovered clickable chrome (top-bar chips, timeline rail, scroll-to-bottom `▼`, dropdown items, queue/turn-status buttons, modal close `[✗]`).
  - Route remaining hardcoded glyphs (`╭ ╮ │ ╰ ╯ ─`, `›`, `▼`, `↪`) through `pager-render/src/glyphs.rs` and remove dead unused `views/status_bar.rs`.
