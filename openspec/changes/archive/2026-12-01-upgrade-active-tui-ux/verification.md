# Verification Record — `upgrade-active-tui-ux`

Date: 2026-12-01  
Branch: `refactor/v3.0`

## Scope Verified (10/10 Approved Items)

- **Wave 1 (P0)**:
  - `#1` Virtual paginated history cold-loading state (`Loading session history…`), top `has_older` boundary hint (`↑ Scroll up for older turns` / `↑ Loading older turns…`), bottom centered `▼` active when `has_newer` and clicking returns to `HistoryPageQuery::Latest`.
  - `#2` `edit.rs` diff line wrapping preserves syntect/hunk `Span` styles, wraps by Unicode display width (CJK-safe), adds single-column `+`/`-`/` ` sign slots and `↪` (`glyphs::wrap_continuation()`) continuation gutter markers.
  - `#3` `session_event.rs` renders `accent_error` left rail + bold `✗ ` prefix for `TurnFailed` / `RetryFailed` / `ModelUnavailable` and `warning` left rail for `TurnHalted`.
  - `#4` `prompt_widget` restores focused empty placeholder (guarded against active ghost/prompt suggestions) and defers compact-mode (`prompt_gap == 0`) `▼` paint after `prompt.draw()` so top border `╭─╮` never erases it.
- **Wave 2 (P1)**:
  - `#5` Eliminated redundant `turn_status` gap (`TurnStatusConfig::default().gap = false`, 3 rows → 2 rows), suppressed duplicate top outer padding inside Dashboard session overlay (`AgentViewLayout::compute_with_overlay`), condensed inline usage telemetry (`1.5M tok · 90% cache` / `≥120 tok · ~90% cache` / `pending · — tok · — cache`).
  - `#6` Populated Prompt-focused shortcuts bar (`Ctrl+X commands`, `Ctrl+\ dashboard`, `Ctrl+P palette`, `Tab scroll`, `F2 settings`); upgraded `Ctrl+X` leader strip to borderless restrained monochrome typography preserving `M/A/E/P/B` and adding `F Fork · T Trajectory · / Find` (no duplicate `L Timeline`) with live routing including non-Vim `/` scrollback search.
  - `#7` Unified floating `ModalWindow` with `BorderType::Rounded` + `dim_area` backdrop; updated `dim_area` to blend both `fg` and non-reset `bg` toward `theme.bg_base`; wired `!plan_prompt_focused` into `render_line_viewer` so Plan preview dims when commenting in Prompt. Kept list/modal selection marked by background + text weight only (zero shifting prefix triangles).
- **Wave 3 (P2)**:
  - `#8` Unhid fenced code block language label in `md_style.rs` (with height estimate updated in `AgentMessageBlock::estimate_extra_rows`), added non-selectable streaming cursor `▍` on active `AgentMessageBlock`, rendered resting dim `▸` in existing bullet column for foldable collapsed blocks + `(+N lines)` counts on truncated collapsed `UserPromptBlock` and `ReadToolCallBlock`, unified `SubagentBlock` header casing to `"Subagent "`.
  - `#9` Calibrated `GrowDay` / `GrowNight` monotonic grayscale contrast ramps and neutral `prompt_border_active`; removed prompt top-border session title (`title: None`); added subtle monochrome bottom-left `VIM` badge when Vim mode is active; fixed missing `·` separator before `multiline`; added `"oscura-midnight" => "Oscura Midnight"`; highlighted `permission_view` `← →` arrows in bold `text_primary`; lifted `chrome_caption_style` opacity to `0.78 / 0.52`.
  - `#10` Extended OSC 22 `SetPointerCursor` across all hovered clickable chrome; routed prompt rounded corners and `expandable_indicator_char` through `glyphs.rs`; removed dead `crates/codegen/pager/src/views/status_bar.rs`.

## Automated Test Results

| Command | Result |
|---------|--------|
| `cargo test --offline -p pager-render --lib` | **1,029 passed, 0 failed**, 1 ignored |
| `cargo test --offline -p pager --lib` (initial full run + targeted rerun of 2 fixed tests) | **6,694 passed, 0 failed**, 7 ignored |
| `cargo test --offline -p pager --test settings_e2e` | **235 passed, 0 failed** |
| `cargo test --offline -p pager-minimal -- --test-threads=1` | **105 passed, 0 failed** |
| `cargo test --offline -p cli` | **3 passed, 0 failed**, 2 ignored |
| `cargo build --offline --bin grow` | **Succeeded** (`dev` profile) |
| `openspec validate --all --strict --no-interactive` | **22 passed, 0 failed** |

## Live PTY Verification (`./target/debug/grow`, `120×40`, isolated temp `HOME`)

- Welcome screen: verified `Solaris Core v0.10.1` and `New session` rendered cleanly.
- Active session initial frame: verified focused empty placeholder (`Build anything`), prompt-focused bottom shortcuts (`commands`, `dashboard`, `palette`, `scroll`), condensed inline usage (`tok`, `cache`), and model label (`mock-fast`) rendered cleanly without prompt top-border session title.
- `Ctrl+X` leader strip: verified `Model`, `Agent`, `Permission`, `Behavior`, `Fork`, `Trajectory`, `Find`, `Stop`, `Close`, `Delete` all visible and `Timeline` absent.
