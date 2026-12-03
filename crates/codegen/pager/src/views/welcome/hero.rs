//! Hero component — the borderless welcome content: logo + text group.
//!
//! Replaces the old bordered hero box. The component is **borderless** (no
//! `Block`/`Borders` anywhere) and separates layout computation
//! ([`compute_hero`]) from rendering ([`render_hero`]).
//!
//! Layout modes (picked by content-area width **and** height, calibrated to
//! the measured assets — big logo 80×35, small logo 50×22):
//!
//! - `w ≥ 143 && h ≥ 39` → side-by-side with the **big** logo.
//! - `w ≥ 113 && h ≥ 26` → side-by-side with the **small** logo.
//! - `w ≥ 54 && h ≥ 26` → stacked (logo above the text group).
//! - smaller → text-only (no logo — a logo that can't fit or would deform
//!   the content is never shown).
//!
//! Side-by-side: the left column is `max(50% of the content width, logo width
//! + padding)`, the logo centered horizontally and vertically inside it; the
//! right column holds the vertically-centered text group: version badge →
//! subtitle → optional runtime meta → menu → optional tip/status slot. Stacked:
//! logo on top, text group below, the whole block vertically centered.
//!
//! The component is parameterized for reuse by the agent empty-state (Task B):
//! `with_menu`, `with_info` and `interactive` (hover styling) can be toggled
//! off; the home page enables all of them. The logo render functions stay
//! standalone in [`super::logo`] so Task B can render a bare centered logo.

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::render::line_utils::truncate_line;
use crate::theme::Theme;
use crate::views::prompt_widget::PromptFlag;

use super::logo::{self, LogoSize};

/// Maximum width (cols) of the centered text group in stacked / text-only mode.
/// Matches the old stacked `MENU_MIN_WIDTH` so the menu row layout is stable.
const STACKED_TEXT_WIDTH: u16 = 51;

/// Maximum width (cols) of the tip slot beneath `Quit` in the hero text group.
/// Matches `MENU_MAX_WIDTH - KEY_RIGHT_PAD` (51 - 4) so wrapped tips align
/// cleanly between the menu labels on the left and the shortcut keys on the right.
const HERO_TIP_MAX_WIDTH: u16 = 47;

const HERO_SUBTITLE: &str = "Async local-first coding agent";

/// Which logo the hero shows (both tiers are the same art family).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum HeroMode {
    /// Logo left, text group right.
    SideBySide(LogoSize),
    /// Logo above the text group.
    Stacked(LogoSize),
    /// No logo — the area is too small to fit one without deforming content.
    TextOnly,
}

/// Inputs to [`compute_hero`].
#[derive(Default)]
pub(super) struct HeroLayoutInput {
    pub(super) content_area: Rect,
    /// Error/warning row height; 0 when there's nothing to show.
    pub(super) error_height: u16,
    /// Optional active runtime metadata line (default model / flags); 0 or 1.
    pub(super) meta_height: u16,
    pub(super) menu_height: u16,
    pub(super) tip_height: u16,
    /// Hide the menu (agent empty-state reuse; the home page keeps it).
    pub(super) with_menu: bool,
}

/// Computed areas for the borderless hero.
pub(super) struct HeroLayout {
    pub(super) mode: HeroMode,
    /// The whole hero block (logo + text group), vertically centered.
    ///
    /// `dead_code` (lib target): read by the geometry tests; the renderer
    /// only consumes the per-section rects below.
    #[allow(dead_code)]
    pub(super) hero: Rect,
    /// Logo area (zero when the mode is [`HeroMode::TextOnly`]).
    pub(super) logo: Rect,
    /// Text group column (version … menu).
    ///
    /// `dead_code` (lib target): read by the geometry tests; the per-section
    /// rects below are all derived from this column.
    #[allow(dead_code)]
    pub(super) text: Rect,
    pub(super) version: Rect,
    /// Grow 3.0.0 runtime tagline.
    pub(super) subtitle: Rect,
    /// Optional active model / runtime flag line, zero when omitted.
    pub(super) meta: Rect,
    pub(super) menu: Rect,
    /// Tip / pending-confirmation / update slot directly below the menu inside
    /// the hero text group (zero when omitted or out of vertical room).
    pub(super) tip: Rect,
    /// Error/warning row above the hero (zero without one).
    pub(super) error: Rect,
}

/// Width (cols) available to the hero tip slot for a given `content_width`.
/// Identical across `SideBySide`, `Stacked`, and `TextOnly` modes because
/// `SideBySide`'s right column is at least `RIGHT_COL_MIN` (55) >= `HERO_TIP_MAX_WIDTH`.
pub(super) fn tip_width(content_width: u16) -> u16 {
    text_group_width(content_width).min(HERO_TIP_MAX_WIDTH)
}

/// Side-by-side gate for the big logo: active logo width + padding + minimum
/// text column (143 cols for the built-in asset) and active logo height +
/// vertical padding (39 rows for the built-in asset).
fn big_gate() -> (u16, u16) {
    (
        LogoSize::Big
            .width()
            .saturating_add(2 * logo::H_PAD)
            .saturating_add(logo::RIGHT_COL_MIN),
        LogoSize::Big.height().saturating_add(2 * logo::V_PAD),
    )
}

/// Side-by-side gate for the small logo: 113 cols × 26 rows for the built-in
/// asset; actual values follow the active resource dimensions.
fn small_gate() -> (u16, u16) {
    (
        LogoSize::Small
            .width()
            .saturating_add(2 * logo::H_PAD)
            .saturating_add(logo::RIGHT_COL_MIN),
        LogoSize::Small.height().saturating_add(2 * logo::V_PAD),
    )
}

/// Stacked gate for the small logo: active logo width/height + padding only
/// (54 cols × 26 rows for the built-in asset).
fn stacked_gate() -> (u16, u16) {
    (
        LogoSize::Small.width().saturating_add(2 * logo::H_PAD),
        LogoSize::Small.height().saturating_add(2 * logo::V_PAD),
    )
}

/// Width of the centered text group in stacked / text-only mode.
fn text_group_width(content_width: u16) -> u16 {
    content_width
        .saturating_sub(2 * logo::H_PAD)
        .min(STACKED_TEXT_WIDTH)
}

/// Text-group geometry for a mode: `(text_width, logo_height, base_block_height)`.
/// The base block height excludes the info slot (added by the caller once it
/// is clamped to fit).
fn mode_geometry(mode: HeroMode, content_width: u16, base_text_height: u16) -> (u16, u16, u16) {
    match mode {
        HeroMode::SideBySide(size) => {
            let left = (content_width / 2).max(size.width().saturating_add(2 * logo::H_PAD));
            (
                content_width.saturating_sub(left),
                size.height(),
                size.height()
                    .saturating_add(2 * logo::V_PAD)
                    .max(base_text_height.saturating_add(2 * logo::V_PAD)),
            )
        }
        HeroMode::Stacked(size) => (
            text_group_width(content_width),
            size.height(),
            size.height()
                .saturating_add(1)
                .saturating_add(base_text_height),
        ),
        HeroMode::TextOnly => (text_group_width(content_width), 0, base_text_height),
    }
}

/// Candidate modes in degradation order for the given content-area size.
fn candidates(w: u16, h: u16) -> &'static [HeroMode] {
    let (big_w, big_h) = big_gate();
    let (small_w, small_h) = small_gate();
    let (stacked_w, stacked_h) = stacked_gate();
    if w >= big_w && h >= big_h {
        &[
            HeroMode::SideBySide(LogoSize::Big),
            HeroMode::SideBySide(LogoSize::Small),
            HeroMode::Stacked(LogoSize::Small),
            HeroMode::TextOnly,
        ]
    } else if w >= small_w && h >= small_h {
        &[
            HeroMode::SideBySide(LogoSize::Small),
            HeroMode::Stacked(LogoSize::Small),
            HeroMode::TextOnly,
        ]
    } else if w >= stacked_w && h >= stacked_h {
        &[HeroMode::Stacked(LogoSize::Small), HeroMode::TextOnly]
    } else {
        &[HeroMode::TextOnly]
    }
}

/// Compute the hero layout. The mode resolves by trying the candidate tiers in
/// degradation order (big → small → stacked-small → text-only) — a logo is
/// only shown when the full block fits without deforming the content.
pub(super) fn compute_hero(input: HeroLayoutInput) -> HeroLayout {
    let zero = Rect::default();
    let content_area = input.content_area;
    let w = content_area.width;
    let h = content_area.height;
    let gap_err = if input.error_height > 0 { 1 } else { 0 };
    let menu_h = if input.with_menu {
        input.menu_height
    } else {
        0
    };
    let meta_h = input.meta_height.min(1);
    let menu_gap = u16::from(menu_h > 0);
    let tip_h = input.tip_height;
    let tip_gap = u16::from(tip_h > 0);
    // version(1) + subtitle(1) + optional meta(0|1) + gap-before-menu(0|1) + menu
    // + gap-before-tip(0|1) + optional tip.
    let text_h = 1 + 1 + meta_h + menu_gap + menu_h + tip_gap + tip_h;

    // Resolve the mode: first candidate whose full block fits.
    let mode = candidates(w, h)
        .iter()
        .copied()
        .find(|&mode| {
            let (_text_w, _logo_h, block_h) = mode_geometry(mode, w, text_h);
            h >= gap_err + input.error_height + block_h
        })
        .unwrap_or(HeroMode::TextOnly);

    let (text_w, _logo_h, block_h) = mode_geometry(mode, w, text_h);

    let slack = h.saturating_sub(gap_err + input.error_height + block_h);
    let top_pad = slack / 2;
    let [_, _, error, hero_slot, _] = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Length(gap_err),
        Constraint::Length(input.error_height),
        Constraint::Length(block_h),
        Constraint::Min(0),
    ])
    .areas(content_area);

    let (logo, text) = match mode {
        HeroMode::SideBySide(size) => {
            let left_w = (hero_slot.width / 2).max(size.width().saturating_add(2 * logo::H_PAD));
            let logo_rect = Rect {
                x: hero_slot.x + (left_w - size.width()) / 2,
                y: hero_slot.y + hero_slot.height.saturating_sub(size.height()) / 2,
                width: size.width(),
                height: size.height().min(hero_slot.height),
            };
            let text_rect = Rect {
                x: hero_slot.x + left_w,
                y: hero_slot.y + hero_slot.height.saturating_sub(text_h) / 2,
                width: hero_slot.width.saturating_sub(left_w),
                height: text_h.min(hero_slot.height),
            };
            (logo_rect, text_rect)
        }
        HeroMode::Stacked(size) => {
            let logo_rect = Rect {
                x: hero_slot.x + (hero_slot.width - size.width()) / 2,
                y: hero_slot.y,
                width: size.width(),
                height: size.height().min(hero_slot.height),
            };
            let text_y = hero_slot.y + size.height() + 1;
            let text_rect = Rect {
                x: hero_slot.x + (hero_slot.width - text_w) / 2,
                y: text_y,
                width: text_w,
                height: text_h.min(content_area.bottom().saturating_sub(text_y)),
            };
            (logo_rect, text_rect)
        }
        HeroMode::TextOnly => {
            let text_rect = Rect {
                x: hero_slot.x + (hero_slot.width - text_w) / 2,
                y: hero_slot.y + hero_slot.height.saturating_sub(text_h) / 2,
                width: text_w,
                height: text_h.min(hero_slot.height),
            };
            (zero, text_rect)
        }
    };

    let version = Rect {
        x: text.x,
        y: text.y,
        width: text.width,
        height: u16::from(text.y < content_area.bottom()),
    };
    let subtitle_y = text.y + 1;
    let subtitle = Rect {
        x: text.x,
        y: subtitle_y,
        width: text.width,
        height: u16::from(subtitle_y < content_area.bottom()),
    };
    let meta_y = text.y + 2;
    let meta = if meta_h > 0 && meta_y < content_area.bottom() {
        Rect {
            x: text.x,
            y: meta_y,
            width: text.width,
            height: meta_h.min(content_area.bottom().saturating_sub(meta_y)),
        }
    } else {
        zero
    };
    let menu_y = text.y + 2 + meta_h + menu_gap;
    let menu_avail = content_area.bottom().saturating_sub(menu_y);
    let menu = if menu_h > 0 && menu_avail > 0 {
        Rect {
            x: text.x,
            y: menu_y,
            width: text.width,
            height: menu_h.min(menu_avail),
        }
    } else {
        zero
    };
    let tip_y = text.y + 2 + meta_h + menu_gap + menu_h + tip_gap;
    let tip_avail = content_area.bottom().saturating_sub(tip_y);
    let tip = if tip_h > 0 && tip_avail > 0 {
        Rect {
            x: text.x,
            y: tip_y,
            width: text.width.min(HERO_TIP_MAX_WIDTH),
            height: tip_h.min(tip_avail),
        }
    } else {
        zero
    };

    HeroLayout {
        mode,
        hero: hero_slot,
        logo,
        text,
        version,
        subtitle,
        meta,
        menu,
        tip,
        error,
    }
}

/// Hit-test rects produced by [`render_hero`].
pub(super) struct HeroRects {
    /// Hit-test rect per menu item row (for click/hover).
    pub(super) menu_rects: Vec<Rect>,
}

/// Render the borderless hero: logo (per the layout mode), then the text group
/// (version badge → subtitle → optional runtime meta → menu). No borders anywhere.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_hero(
    layout: &HeroLayout,
    buf: &mut Buffer,
    theme: &Theme,
    model_name: &str,
    flags: &[PromptFlag<'_>],
    menu_items: &[(&str, &str)],
    selected: Option<usize>,
    mouse_pos: Option<(u16, u16)>,
    interactive: bool,
    frame: crate::motion::FrameStamp,
) -> HeroRects {
    let hover = interactive.then_some(mouse_pos).flatten();

    if layout.logo.height > 0 {
        let logo = match layout.mode {
            HeroMode::SideBySide(size) | HeroMode::Stacked(size) => size.art(),
            HeroMode::TextOnly => unreachable!("no logo rect in text-only mode"),
        };
        logo::render_logo_into(layout.logo, buf, theme, logo, frame);
    }

    super::render_version_badge(
        layout.version,
        buf,
        theme,
        0,
        super::VersionBadgeMode::HeroInline,
    );

    if layout.subtitle.height > 0 {
        let subtitle_style = Style::default().fg(theme.gray_bright);
        buf.set_span(
            layout.subtitle.x,
            layout.subtitle.y,
            &Span::styled(HERO_SUBTITLE, subtitle_style),
            layout.subtitle.width,
        );
    }

    if layout.meta.height > 0 && (!model_name.is_empty() || !flags.is_empty()) {
        let mut spans: Vec<Span<'static>> = Vec::new();
        if !model_name.is_empty() {
            spans.push(Span::styled("model ", Style::default().fg(theme.gray_dim)));
            spans.push(Span::styled(
                model_name.to_owned(),
                Style::default().fg(theme.accent_model),
            ));
        }
        for flag in flags {
            if !spans.is_empty() {
                spans.push(Span::styled(" · ", Style::default().fg(theme.gray_dim)));
            }
            let style = Style::default().fg(flag.color.unwrap_or(theme.warning));
            spans.push(Span::styled(flag.text.to_owned(), style));
        }
        let line = truncate_line(Line::from(spans), layout.meta.width as usize);
        buf.set_line(layout.meta.x, layout.meta.y, &line, layout.meta.width);
    }

    let menu_rects = if layout.menu.height > 0 {
        super::menu::render_menu(
            layout.menu,
            buf,
            theme,
            menu_items,
            selected,
            hover,
            layout.menu.width,
        )
    } else {
        vec![]
    };

    HeroRects { menu_rects }
}

/// Word-wrap `text` into lines no wider than `width` columns. A single word
/// longer than `width` becomes its own (over-wide) line; the renderer clips it.
#[cfg(test)]
fn wrap_lines(text: &str, width: u16) -> Vec<String> {
    use unicode_width::UnicodeWidthStr;

    let w = width as usize;
    let mut lines: Vec<String> = Vec::new();
    if w == 0 {
        return lines;
    }
    let mut current = String::new();
    for word in text.split_whitespace() {
        if current.is_empty() {
            current = word.to_string();
        } else if current.width() + 1 + word.width() <= w {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Word-wrap `text` into at most `max_lines` rows at (`x`, `y`). Overflow ends
/// the last row with a `…` painted in `ell_style`. Returns whether the text was
/// truncated.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn render_wrapped_text(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    text: &str,
    style: Style,
    ell_style: Style,
    max_lines: usize,
) -> bool {
    use unicode_width::UnicodeWidthStr;

    if max_lines == 0 || width == 0 {
        return false;
    }
    let w = width as usize;
    let lines = wrap_lines(text, width);
    let truncated = lines.len() > max_lines;
    let visible = max_lines.min(lines.len());

    for (i, line) in lines.iter().take(visible).enumerate() {
        let row = y + i as u16;
        if i + 1 == visible && truncated {
            // Hard-cut the text and append our own styled `…` (no built-in one).
            let (head, ell_x) = if line.width() < w {
                (line.as_str(), x + line.width() as u16)
            } else {
                let cut =
                    crate::render::line_utils::byte_offset_at_width(line, w.saturating_sub(1));
                (&line[..cut], x + line[..cut].width() as u16)
            };
            buf.set_span(x, row, &Span::styled(head, style), width);
            buf.set_span(ell_x, row, &Span::styled("…", ell_style), 1);
        } else {
            buf.set_span(x, row, &Span::styled(line.as_str(), style), width);
        }
    }
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::style::Style;

    fn extract_text(buf: &Buffer, x: u16, y: u16, width: u16) -> String {
        (x..x + width)
            .map(|col| {
                buf.cell((col, y))
                    .map_or(' ', |c| c.symbol().chars().next().unwrap_or(' '))
            })
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn theme() -> crate::theme::Theme {
        crate::theme::Theme::current()
    }

    fn layout(w: u16, h: u16) -> HeroLayout {
        compute_hero(HeroLayoutInput {
            content_area: Rect::new(0, 0, w, h),
            menu_height: 4,
            with_menu: true,
            ..Default::default()
        })
    }

    // ── Logo tiering (three levels, both dimensions) ──────────────────────

    #[test]
    fn hero_tiers_by_width_and_height() {
        // Big: ≥ 143 wide AND ≥ 39 tall.
        assert_eq!(layout(150, 45).mode, HeroMode::SideBySide(LogoSize::Big));
        assert_eq!(layout(143, 39).mode, HeroMode::SideBySide(LogoSize::Big));
        // Width matters: one column short of the big gate → small.
        assert_eq!(layout(142, 45).mode, HeroMode::SideBySide(LogoSize::Small));
        // Height matters: one row short of the big gate → small.
        assert_eq!(layout(150, 38).mode, HeroMode::SideBySide(LogoSize::Small));
        // Small: ≥ 113 wide AND ≥ 26 tall.
        assert_eq!(layout(113, 26).mode, HeroMode::SideBySide(LogoSize::Small));
        assert_eq!(layout(113, 40).mode, HeroMode::SideBySide(LogoSize::Small));
        // Stacked: small logo on top of the text group.
        assert_eq!(layout(112, 30).mode, HeroMode::Stacked(LogoSize::Small));
        assert_eq!(layout(80, 30).mode, HeroMode::Stacked(LogoSize::Small));
        // None: too narrow or too short for even the small logo.
        assert_eq!(layout(33, 30).mode, HeroMode::TextOnly);
        assert_eq!(layout(53, 40).mode, HeroMode::TextOnly);
        assert_eq!(layout(100, 25).mode, HeroMode::TextOnly);
        assert_eq!(layout(100, 18).mode, HeroMode::TextOnly);
    }

    #[test]
    fn hero_falls_back_when_fixed_rows_steal_space() {
        // In side-by-side mode, a tip sits inside the right column alongside
        // the logo and does not steal vertical rows from the logo.
        let side_by_side_with_tip = compute_hero(HeroLayoutInput {
            content_area: Rect::new(0, 0, 120, 28),
            menu_height: 4,
            tip_height: 2,
            with_menu: true,
            ..Default::default()
        });
        assert_eq!(
            side_by_side_with_tip.mode,
            HeroMode::SideBySide(LogoSize::Small)
        );

        // An error banner above the hero DOES eat rows the small logo needs,
        // degrading cleanly rather than overflowing.
        let with_error = compute_hero(HeroLayoutInput {
            content_area: Rect::new(0, 0, 120, 28),
            error_height: 2,
            menu_height: 4,
            with_menu: true,
            ..Default::default()
        });
        assert_eq!(with_error.mode, HeroMode::TextOnly);

        // In stacked mode, a tip below Quit adds to the stacked height and
        // degrades to TextOnly when the combined block would overflow.
        let stacked_with_tip = compute_hero(HeroLayoutInput {
            content_area: Rect::new(0, 0, 80, 31),
            menu_height: 4,
            tip_height: 2,
            with_menu: true,
            ..Default::default()
        });
        assert_eq!(stacked_with_tip.mode, HeroMode::TextOnly);
    }

    #[test]
    fn hero_tip_sits_below_menu_aligned_with_text_column() {
        for (w, h, expected_mode) in [
            (180u16, 45u16, HeroMode::SideBySide(LogoSize::Big)),
            (120u16, 35u16, HeroMode::SideBySide(LogoSize::Small)),
            (80u16, 38u16, HeroMode::Stacked(LogoSize::Small)),
            (48u16, 20u16, HeroMode::TextOnly),
        ] {
            let l = compute_hero(HeroLayoutInput {
                content_area: Rect::new(0, 0, w, h),
                meta_height: 1,
                menu_height: 4,
                tip_height: 2,
                with_menu: true,
                ..Default::default()
            });
            assert_eq!(l.mode, expected_mode, "size {w}x{h}");
            assert_eq!(l.tip.x, l.menu.x, "tip left-aligned with menu ({w}x{h})");
            assert_eq!(
                l.tip.y,
                l.menu.y + l.menu.height + 1,
                "tip sits one blank row below Quit ({w}x{h})"
            );
            assert_eq!(l.tip.height, 2, "full tip height preserved ({w}x{h})");
            assert_eq!(l.tip.width, tip_width(w), "tip width matches helper ({w}x{h})");
            assert!(l.tip.width <= HERO_TIP_MAX_WIDTH);
        }
    }

    // ── Geometry ──────────────────────────────────────────────────────────

    #[test]
    fn hero_side_by_side_geometry() {
        let l = layout(200, 45);
        // Left column = max(50% of the content width, logo + padding) = 100.
        assert_eq!(l.hero.width, 200);
        assert_eq!(l.logo.width, 80);
        assert_eq!(l.logo.x, 10, "logo centered in the left column");
        assert_eq!(l.text.x, 100, "text group starts at the column split");
        assert!(l.logo.y >= l.hero.y);
        assert!(l.logo.y + l.logo.height <= l.hero.y + l.hero.height);
        assert_eq!(l.version.height, 1);
        assert!(l.menu.y > l.version.y, "menu sits below the version row");
    }

    #[test]
    fn hero_stacked_geometry() {
        let l = layout(80, 30);
        assert_eq!(l.mode, HeroMode::Stacked(LogoSize::Small));
        assert_eq!(l.logo.width, 50);
        assert_eq!(l.logo.x, 15, "stacked logo horizontally centered");
        assert_eq!(l.text.y, l.logo.y + l.logo.height + 1);
        assert_eq!(l.text.width, 51, "stacked text group uses the stable width");
    }

    #[test]
    fn hero_no_logo_when_too_small() {
        let l = layout(30, 20);
        assert_eq!(l.mode, HeroMode::TextOnly);
        assert_eq!(l.logo.height, 0);
        assert_eq!(
            l.text.width, 26,
            "text group shrinks to the available width"
        );
    }

    #[test]
    fn hero_keeps_version_subtitle_menu_order() {
        let l = layout(120, 40);
        assert_eq!(l.mode, HeroMode::SideBySide(LogoSize::Small));
        assert!(l.version.y == l.text.y);
        assert!(l.subtitle.y == l.text.y + 1);
        assert!(l.menu.y > l.subtitle.y);
        assert_eq!(l.menu.height, 4);
        // Without model/flags → no meta row, subtitle shown.
        assert_eq!(l.meta.height, 0);
        assert!(l.subtitle.height > 0);
    }

    // ── Borderless ────────────────────────────────────────────────────────

    #[test]
    fn hero_renders_no_border_glyphs() {
        let area = Rect::new(0, 0, 150, 50);
        let mut buf = Buffer::empty(area);
        let items = [
            ("enter", "New session"),
            ("ctrl+w", "New worktree"),
            ("ctrl+s", "Resume session"),
            ("ctrl+q", "Quit"),
        ];
        let l = compute_hero(HeroLayoutInput {
            content_area: area,
            meta_height: 1,
            menu_height: 4,
            with_menu: true,
            ..Default::default()
        });
        render_hero(
            &l,
            &mut buf,
            &theme(),
            "deepseek/deepseek-flash",
            &[],
            &items,
            None,
            None,
            true,
            crate::motion::FrameStamp::default(),
        );
        let border_chars = [
            '╭', '╮', '╰', '╯', '│', '─', '┌', '┐', '└', '┘', '┼', '├', '┤', '┬', '┴',
        ];
        for y in 0..area.height {
            for x in 0..area.width {
                let sym = buf.cell((x, y)).map_or("", |c| c.symbol());
                assert!(
                    !sym.chars().any(|ch| border_chars.contains(&ch)),
                    "border glyph `{sym}` at ({x}, {y}) — the hero must be borderless"
                );
            }
        }
    }

    #[test]
    fn hero_menu_rects_follow_rows() {
        let area = Rect::new(0, 0, 100, 40);
        let mut buf = Buffer::empty(area);
        let items = [
            ("enter", "New session"),
            ("ctrl+w", "New worktree"),
            ("ctrl+s", "Resume session"),
            ("ctrl+q", "Quit"),
        ];
        let l = compute_hero(HeroLayoutInput {
            content_area: area,
            menu_height: 4,
            with_menu: true,
            ..Default::default()
        });
        let rects = render_hero(
            &l,
            &mut buf,
            &theme(),
            "",
            &[],
            &items,
            None,
            None,
            false,
            crate::motion::FrameStamp::default(),
        );
        assert_eq!(rects.menu_rects.len(), 4);
        assert!(rects.menu_rects[1].y > rects.menu_rects[0].y);
        assert!(rects.menu_rects[2].y > rects.menu_rects[1].y);
        assert!(rects.menu_rects[3].y > rects.menu_rects[2].y);
    }

    // ── Announcement / wrapping (moved from the old hero box) ─────────────

    #[test]
    fn wrap_short_text_single_line() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 3));
        render_wrapped_text(
            &mut buf,
            0,
            0,
            40,
            "hello world",
            Style::default(),
            Style::default(),
            2,
        );
        assert_eq!(extract_text(&buf, 0, 0, 40), "hello world");
        assert_eq!(extract_text(&buf, 0, 1, 40), "");
    }

    #[test]
    fn wrap_long_text_two_lines() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 3));
        render_wrapped_text(
            &mut buf,
            0,
            0,
            20,
            "one two three four five six",
            Style::default(),
            Style::default(),
            2,
        );
        let line0 = extract_text(&buf, 0, 0, 20);
        let line1 = extract_text(&buf, 0, 1, 20);
        assert!(!line0.is_empty());
        assert!(!line1.is_empty());
        assert_eq!(extract_text(&buf, 0, 2, 20), "");
    }

    #[test]
    fn wrap_empty_text() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 2));
        render_wrapped_text(
            &mut buf,
            0,
            0,
            20,
            "",
            Style::default(),
            Style::default(),
            2,
        );
        assert_eq!(extract_text(&buf, 0, 0, 20), "");
    }

    #[test]
    fn wrap_zero_max_lines() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 2));
        render_wrapped_text(
            &mut buf,
            0,
            0,
            20,
            "hello",
            Style::default(),
            Style::default(),
            0,
        );
        assert_eq!(extract_text(&buf, 0, 0, 20), "");
    }

    #[test]
    fn wrap_respects_max_lines() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 5));
        render_wrapped_text(
            &mut buf,
            0,
            0,
            10,
            "a b c d e f g h i j k l",
            Style::default(),
            Style::default(),
            1,
        );
        assert!(!extract_text(&buf, 0, 0, 10).is_empty());
        assert_eq!(extract_text(&buf, 0, 1, 10), "");
    }
}
