//! UserPromptBlock - displays user input.

use std::ops::Range;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::render::wrapping::{RtOptions, word_wrap_line_with_joiners};
use crate::scrollback::block::BlockContent;
use crate::scrollback::types::{
    AccentStyle, BlockBackground, BlockContext, BlockLine, BlockOutput, DisplayMode, Selectable,
};

const USER_PROMPT_BODY_RANGE: u16 = 0;
/// Max visible content lines when an ordinary user prompt is collapsed
/// (2 body preview lines + 1 dedicated disclosure footer when overflowing).
const COLLAPSED_MAX_LINES: usize = 3;
/// Max visible body preview lines when a delegated prompt is collapsed
/// beneath its `▸ Delegated from …` header (total 2 content lines = 4 rows with vpad).
const DELEGATED_COLLAPSED_BODY_LINES: usize = 1;
const DELEGATED_COLLAPSED_TOTAL_LINES: usize = 1 + DELEGATED_COLLAPSED_BODY_LINES;
use crate::appearance::AppearanceConfig;
use crate::theme::Theme;

/// Format a hidden visual line count: `"+1 line"` or `"+6 lines"`.
fn format_hidden_lines_label(hidden: usize) -> String {
    let unit = if hidden == 1 { "line" } else { "lines" };
    format!("+{hidden} {unit}")
}

/// Truncate `text` to fit within `max_width` display columns, appending `"…"`
/// when shortened.
fn truncate_to_display_width(text: &str, max_width: usize) -> String {
    if text.width() <= max_width {
        return text.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "\u{2026}".to_owned();
    }
    let target = max_width - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > target {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('\u{2026}');
    out
}

/// Intermediate wrapped body row retaining metadata needed to append a clean
/// continuation ellipsis without mutating selection bounds.
struct WrappedBodyLine {
    block_line: BlockLine,
    content: Line<'static>,
    line_prefix: String,
    logical_idx: usize,
    source_start: usize,
    soft_wrapped: bool,
}

/// Drop invalid token ranges (replay meta is untrusted): out of bounds, not
/// on char boundaries, or empty. Survivors are sorted; overlaps with an
/// earlier kept range are dropped so span slicing never goes backwards.
fn sanitize_token_ranges(text: &str, mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| {
        r.start < r.end
            && r.end <= text.len()
            && text.is_char_boundary(r.start)
            && text.is_char_boundary(r.end)
    });
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        if out.last().is_some_and(|prev| r.start < prev.end) {
            continue;
        }
        out.push(r);
    }
    out
}

/// Split one logical line into token/body spans by intersecting the line's
/// byte span in the block text with the (sanitized) token ranges.
fn token_styled_line(
    line_text: &str,
    line_start: usize,
    ranges: &[Range<usize>],
    token_style: Style,
    body_style: Style,
) -> Line<'static> {
    let line_end = line_start + line_text.len();
    let mut spans = Vec::new();
    let mut pos = line_start;
    for r in ranges {
        let start = r.start.clamp(line_start, line_end);
        let end = r.end.clamp(line_start, line_end);
        if start >= end {
            continue;
        }
        if start > pos {
            spans.push(Span::styled(
                line_text[pos - line_start..start - line_start].to_string(),
                body_style,
            ));
        }
        spans.push(Span::styled(
            line_text[start - line_start..end - line_start].to_string(),
            token_style,
        ));
        pos = end;
    }
    if pos < line_end {
        spans.push(Span::styled(
            line_text[pos - line_start..].to_string(),
            body_style,
        ));
    }
    Line::from(spans)
}

/// Block displaying a user's prompt.
#[derive(Debug, Clone)]
pub struct UserPromptBlock {
    /// Stable wire identity used to reconcile optimistic and ACP-rendered echoes.
    pub message_id: Option<String>,
    /// The user's input text.
    pub text: String,
    /// Whether this was a bash command (! prefix).
    pub is_bash: bool,
    /// Whether this prompt was injected by the scheduler (cron/loop).
    pub is_cron: bool,
    /// Mid-turn interjection. Renders identically to a typed prompt but is
    /// excluded from shell prompt-index bookkeeping — the shell numbers only
    /// turn-starting prompts, so counting interjections would skew the
    /// positional prompt↔entry mapping used by rewind.
    pub is_interjection: bool,
    /// When present, this prompt was delegated from a parent conversation (e.g.
    /// `"main"`) to launch a subagent rather than typed directly by the user.
    /// Renders with a distinct accent bar and `↳ Delegated from <source>` header
    /// inside the elevated prompt band while retaining folding and copy behavior.
    pub delegated_from: Option<String>,
    /// Target agent/profile label for a delegated prompt when it differs from
    /// the parent's active agent (e.g. `"explore"`, `"software-engineering/coder"`).
    pub delegated_agent: Option<String>,
    pub prompt_index: Option<usize>,
    /// Sanitized byte ranges into `text` rendered in the skill accent color
    /// (recognized `/command` tokens). Empty = plain prompt styling. This is
    /// the sole skill signal — a leading skill invocation is `[0..token_end]`.
    pub skill_token_ranges: Vec<Range<usize>>,
}

impl UserPromptBlock {
    /// Create a new user prompt block.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            message_id: None,
            text: text.into(),
            is_bash: false,
            is_cron: false,
            is_interjection: false,
            delegated_from: None,
            delegated_agent: None,
            prompt_index: None,
            skill_token_ranges: Vec::new(),
        }
    }

    /// Get the copyable text for this block.
    pub fn copy_text(&self) -> String {
        self.text.clone()
    }

    /// Create a new bash command prompt block.
    pub fn bash(text: impl Into<String>) -> Self {
        Self {
            message_id: None,
            text: text.into(),
            is_bash: true,
            is_cron: false,
            is_interjection: false,
            delegated_from: None,
            delegated_agent: None,
            prompt_index: None,
            skill_token_ranges: Vec::new(),
        }
    }

    /// Create a new skill invocation prompt block. The leading token on the
    /// first line (up to whitespace, or the whole line) gets the skill accent.
    pub fn skill(text: impl Into<String>) -> Self {
        let text = text.into();
        let first_line = text.lines().next().unwrap_or("");
        let token_end = first_line
            .find(char::is_whitespace)
            .unwrap_or(first_line.len());
        #[allow(clippy::single_range_in_vec_init)] // field is multi-range capable
        let skill_token_ranges = if token_end > 0 {
            vec![0..token_end]
        } else {
            Vec::new()
        };
        Self {
            message_id: None,
            text,
            is_bash: false,
            is_cron: false,
            is_interjection: false,
            delegated_from: None,
            delegated_agent: None,
            prompt_index: None,
            skill_token_ranges,
        }
    }

    /// Create a plain user prompt with recognized mid-text slash tokens
    /// styled in the skill accent. Ranges are sanitized here — replay meta
    /// is untrusted, so invalid ranges are dropped rather than panicking.
    pub fn with_skill_tokens(text: impl Into<String>, ranges: Vec<Range<usize>>) -> Self {
        let text = text.into();
        let skill_token_ranges = sanitize_token_ranges(&text, ranges);
        Self {
            message_id: None,
            text,
            is_bash: false,
            is_cron: false,
            is_interjection: false,
            delegated_from: None,
            delegated_agent: None,
            prompt_index: None,
            skill_token_ranges,
        }
    }

    /// Create a scheduled (cron) prompt block.
    pub fn cron(text: impl Into<String>) -> Self {
        Self {
            message_id: None,
            text: text.into(),
            is_bash: false,
            is_cron: true,
            is_interjection: false,
            delegated_from: None,
            delegated_agent: None,
            prompt_index: None,
            skill_token_ranges: Vec::new(),
        }
    }

    /// Create a mid-turn interjection prompt block (standard prompt
    /// rendering; never receives a shell prompt index).
    pub fn interjection(text: impl Into<String>) -> Self {
        Self {
            message_id: None,
            text: text.into(),
            is_bash: false,
            is_cron: false,
            is_interjection: true,
            delegated_from: None,
            delegated_agent: None,
            prompt_index: None,
            skill_token_ranges: Vec::new(),
        }
    }

    /// Create a parent-delegated task prompt block for a child conversation.
    pub fn delegated(text: impl Into<String>, source: impl Into<String>) -> Self {
        let raw_source = source.into();
        let source = if raw_source.trim().is_empty() {
            "main".to_owned()
        } else {
            raw_source.trim().to_owned()
        };
        Self {
            message_id: None,
            text: text.into(),
            is_bash: false,
            is_cron: false,
            is_interjection: false,
            delegated_from: Some(source),
            delegated_agent: None,
            prompt_index: None,
            skill_token_ranges: Vec::new(),
        }
    }

    pub fn with_delegated_agent(mut self, agent: Option<String>) -> Self {
        self.delegated_agent = agent
            .map(|a| a.trim().to_owned())
            .filter(|a| !a.is_empty());
        self
    }

    pub fn with_message_id(mut self, message_id: impl Into<String>) -> Self {
        self.message_id = Some(message_id.into());
        self
    }

    /// Maximum body lines rendered when this prompt is collapsed (excluding the
    /// delegated header row, which is accounted for by `estimate_extra_rows`).
    pub(crate) fn collapsed_body_line_cap(&self) -> u16 {
        if self.delegated_from.is_some() {
            DELEGATED_COLLAPSED_BODY_LINES as u16
        } else {
            COLLAPSED_MAX_LINES as u16
        }
    }

    /// Elevated band behind user-prompt rows so turns are scannable in a long
    /// transcript. Pure band selection (no process-global reads) — unit-tested
    /// without toggling `terminal_native_lock`, which races concurrent
    /// `Theme::current()` tests that do not hold the theme test mutex.
    ///
    /// - Terminal-native / minimal: ANSI bright black as **background** — dark
    ///   profiles elevate off black, light profiles darken off white (bright-black
    ///   / `dark-ansi` slot). Semantic line bg survives
    ///   `flat_background` (unlike block-level `bg_light`, which minimal strips).
    ///   Selected prompts step up to silver (`Gray`) for a clearer focus cue.
    /// - RGB themes: `bg_light` (matches the fullscreen prompt band).
    fn prompt_band_color_for(
        theme: &Theme,
        is_selected: bool,
        terminal_native: bool,
    ) -> Option<ratatui::style::Color> {
        use ratatui::style::Color;
        if terminal_native {
            Some(if is_selected {
                Color::Gray
            } else {
                Color::DarkGray
            })
        } else {
            match theme.bg_light {
                Color::Reset => None,
                c => Some(c),
            }
        }
    }

    /// Prefix/body/skill styles. Bold only when `terminal_native` (minimal mode).
    /// Cyan pointer when `accent_user` is Reset so OSC 12 leaves the host cursor alone.
    fn prompt_styles(theme: &Theme, terminal_native: bool) -> (Style, Style, Style) {
        let prefix_color = match theme.accent_user {
            ratatui::style::Color::Reset => ratatui::style::Color::Cyan,
            c => c,
        };
        let mut prefix_style = theme.fg(prefix_color);
        let mut text_style = theme.fg(theme.text_primary);
        let mut skill_style = theme.fg(theme.accent_skill);
        if terminal_native {
            prefix_style = prefix_style.add_modifier(Modifier::BOLD);
            text_style = text_style.add_modifier(Modifier::BOLD);
            skill_style = skill_style.add_modifier(Modifier::BOLD);
        }
        (prefix_style, text_style, skill_style)
    }

    /// Wrap and style the prompt text, returning visual lines bounded by
    /// `max_lines` when provided (honoring both fold collapse and sticky-header
    /// row budgets).
    fn wrap_prompt_lines(
        &self,
        width: u16,
        max_lines: Option<usize>,
        show_prefix: bool,
        is_selected: bool,
        show_expanded_fold_cue: bool,
    ) -> Vec<BlockLine> {
        let theme = Theme::current();
        // Minimal mode engages this lock; read it here instead of app state.
        let terminal_native = crate::theme::cache::terminal_native_locked();
        let band = Self::prompt_band_color_for(&theme, is_selected, terminal_native);
        let (prefix_style, text_style, skill_style) = Self::prompt_styles(&theme, terminal_native);
        let with_band = |line: BlockLine| -> BlockLine {
            match band {
                Some(c) => line.with_background(c),
                None => line,
            }
        };

        let prefix = if !show_prefix {
            ""
        } else if self.delegated_from.is_some() {
            "  "
        } else if self.is_bash {
            "$ "
        } else if self.is_cron {
            "\u{21BB}  "
        } else {
            crate::glyphs::prompt_arrow()
        };
        let prefix_width = prefix.width();
        let has_visible_prefix = prefix_width > 0;
        let base_content_width = (width as usize).saturating_sub(prefix_width).max(1);

        let wrapped_body = self.wrap_all_body_lines(
            prefix,
            prefix_width,
            has_visible_prefix,
            base_content_width,
            prefix_style,
            text_style,
            skill_style,
            band,
        );
        let total_body_lines = wrapped_body.len();
        let dim_style = Style::default().fg(theme.gray_dim);

        if let Some(ref source) = self.delegated_from {
            let body_budget = max_lines.map(|m| m.saturating_sub(1));
            let keep = body_budget.map_or(total_body_lines, |b| b.min(total_body_lines));
            let hidden = total_body_lines.saturating_sub(keep);

            let header = self.build_delegated_header_line(
                source,
                width as usize,
                hidden,
                show_expanded_fold_cue && self.is_foldable() && total_body_lines > DELEGATED_COLLAPSED_BODY_LINES,
                &theme,
                terminal_native,
                band,
            );
            let mut out = Vec::with_capacity(1 + keep);
            out.push(header);
            for (idx, row) in wrapped_body.into_iter().take(keep).enumerate() {
                let block_line = if hidden > 0 && idx + 1 == keep && row.soft_wrapped {
                    Self::append_trailing_ellipsis(
                        row,
                        "\u{2026}",
                        dim_style,
                        prefix_style,
                        prefix_width,
                        has_visible_prefix,
                        base_content_width,
                        band,
                    )
                } else {
                    row.block_line
                };
                out.push(block_line);
            }
            return out;
        }

        // Ordinary user prompt: honor `max_lines` strictly without jamming
        // `(+N lines)` into the end of a content line.
        if let Some(budget) = max_lines
            && total_body_lines > budget
        {
            if budget <= 1 {
                // Ultra-tight sticky budget (1 row): fit first line + dim ellipsis.
                if let Some(row) = wrapped_body.into_iter().next() {
                    let line = Self::append_trailing_ellipsis(
                        row,
                        " \u{2026}",
                        dim_style,
                        prefix_style,
                        prefix_width,
                        has_visible_prefix,
                        base_content_width,
                        band,
                    );
                    return vec![line];
                }
                return Vec::new();
            }

            let keep = budget - 1;
            let hidden = total_body_lines - keep;
            let mut out = Vec::with_capacity(budget);
            for (idx, row) in wrapped_body.into_iter().take(keep).enumerate() {
                let block_line = if idx + 1 == keep && row.soft_wrapped {
                    Self::append_trailing_ellipsis(
                        row,
                        "\u{2026}",
                        dim_style,
                        prefix_style,
                        prefix_width,
                        has_visible_prefix,
                        base_content_width,
                        band,
                    )
                } else {
                    row.block_line
                };
                out.push(block_line);
            }
            let indent = " ".repeat(prefix_width);
            let footer_text = format!(
                "{} {}",
                crate::glyphs::disclosure_closed(),
                format_hidden_lines_label(hidden)
            );
            let footer_fit = truncate_to_display_width(&footer_text, base_content_width);
            out.push(with_band(BlockLine {
                content: Line::from(vec![
                    Span::styled(indent, prefix_style),
                    Span::styled(footer_fit, dim_style),
                ]),
                selectable: Selectable::None,
                selection_range: None,
                ..Default::default()
            }));
            return out;
        }

        let mut out: Vec<BlockLine> = wrapped_body.into_iter().map(|r| r.block_line).collect();
        if show_expanded_fold_cue && self.is_foldable() && total_body_lines > COLLAPSED_MAX_LINES {
            let indent = " ".repeat(prefix_width);
            let footer_text = format!("{} Collapse", crate::glyphs::disclosure_open());
            let footer_fit = truncate_to_display_width(&footer_text, base_content_width);
            out.push(with_band(BlockLine {
                content: Line::from(vec![
                    Span::styled(indent, prefix_style),
                    Span::styled(footer_fit, dim_style),
                ]),
                selectable: Selectable::None,
                selection_range: None,
                ..Default::default()
            }));
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn build_delegated_header_line(
        &self,
        source: &str,
        max_width: usize,
        hidden: usize,
        expanded_foldable: bool,
        theme: &Theme,
        terminal_native: bool,
        band: Option<ratatui::style::Color>,
    ) -> BlockLine {
        let accent_color = match theme.accent_assistant {
            ratatui::style::Color::Reset => ratatui::style::Color::Magenta,
            c => c,
        };
        let badge_style = theme.fg(accent_color).add_modifier(Modifier::BOLD);
        let mut source_style = Style::default().fg(theme.gray_bright);
        if terminal_native {
            source_style = source_style.add_modifier(Modifier::BOLD);
        }
        let dim_style = Style::default().fg(theme.gray_dim);

        let glyph = if hidden > 0 {
            crate::glyphs::disclosure_closed()
        } else if expanded_foldable {
            crate::glyphs::disclosure_open()
        } else {
            "\u{21B3}"
        };
        let prefix_text = format!("{glyph} Delegated");
        let suffix_text = if hidden > 0 {
            format!(" \u{00B7} {}", format_hidden_lines_label(hidden))
        } else {
            String::new()
        };

        let full_agent = self.delegated_agent.as_deref();
        let short_agent = full_agent.map(|a| a.rsplit('/').next().unwrap_or(a));
        let source_seg = format!(" from {source}");
        let arrow = " \u{2192} ";

        let build_spans = |src: &str, agent: Option<&str>, suffix: &str| -> Vec<Span<'static>> {
            let mut spans = vec![
                Span::styled(format!("{glyph} "), badge_style),
                Span::styled("Delegated", badge_style),
            ];
            if !src.is_empty() {
                spans.push(Span::styled(src.to_owned(), source_style));
            }
            if let Some(a) = agent
                && !a.is_empty()
            {
                spans.push(Span::styled(arrow, dim_style));
                spans.push(Span::styled(a.to_owned(), badge_style));
            }
            if !suffix.is_empty() {
                spans.push(Span::styled(suffix.to_owned(), dim_style));
            }
            spans
        };

        let spans = if max_width == 0 {
            build_spans(&source_seg, full_agent, &suffix_text)
        } else {
            let total_w = |src: &str, agent: Option<&str>, suffix: &str| -> usize {
                prefix_text.width()
                    + src.width()
                    + agent.map_or(0, |a| arrow.width() + a.width())
                    + suffix.width()
            };
            if total_w(&source_seg, full_agent, &suffix_text) <= max_width {
                build_spans(&source_seg, full_agent, &suffix_text)
            } else if short_agent != full_agent
                && total_w(&source_seg, short_agent, &suffix_text) <= max_width
            {
                build_spans(&source_seg, short_agent, &suffix_text)
            } else {
                // Keep `▸ Delegated` and `· +N lines` intact when possible;
                // clamp middle metadata (`from <source>` / `→ <agent>`).
                let fixed_w = prefix_text.width() + suffix_text.width();
                if fixed_w <= max_width {
                    let avail = max_width - fixed_w;
                    let candidate_agent = short_agent.or(full_agent);
                    if let Some(agent) = candidate_agent {
                        let agent_full_w = arrow.width() + agent.width();
                        if source_seg.width() + arrow.width() + 2 <= avail {
                            // Fit full source + truncated agent
                            let agent_max = avail.saturating_sub(source_seg.width() + arrow.width());
                            let clipped_agent = truncate_to_display_width(agent, agent_max);
                            build_spans(&source_seg, Some(&clipped_agent), &suffix_text)
                        } else if agent_full_w <= avail {
                            // Prefer full short agent + truncated source if room
                            let src_max = avail.saturating_sub(agent_full_w);
                            let clipped_src = if src_max >= 6 {
                                truncate_to_display_width(&source_seg, src_max)
                            } else {
                                String::new()
                            };
                            build_spans(&clipped_src, Some(agent), &suffix_text)
                        } else if avail > arrow.width() + 1 {
                            let clipped_agent =
                                truncate_to_display_width(agent, avail - arrow.width());
                            build_spans("", Some(&clipped_agent), &suffix_text)
                        } else {
                            build_spans("", None, &suffix_text)
                        }
                    } else {
                        let clipped_src = if avail >= 6 {
                            truncate_to_display_width(&source_seg, avail)
                        } else {
                            String::new()
                        };
                        build_spans(&clipped_src, None, &suffix_text)
                    }
                } else {
                    // Ultra-narrow terminal: compact prefix + count or clipped text.
                    let compact = if hidden > 0 {
                        format!("{glyph} Delegated (+{hidden})")
                    } else {
                        prefix_text
                    };
                    vec![Span::styled(
                        truncate_to_display_width(&compact, max_width),
                        badge_style,
                    )]
                }
            }
        };

        let mut header = BlockLine {
            content: Line::from(spans),
            selectable: Selectable::None,
            selection_range: None,
            ..Default::default()
        };
        if let Some(c) = band {
            header = header.with_background(c);
        }
        header
    }

    #[allow(clippy::too_many_arguments)]
    fn append_trailing_ellipsis(
        row: WrappedBodyLine,
        suffix: &str,
        suffix_style: Style,
        prefix_style: Style,
        prefix_width: usize,
        has_visible_prefix: bool,
        base_content_width: usize,
        band: Option<ratatui::style::Color>,
    ) -> BlockLine {
        let suffix_width = suffix.width();
        let final_content = if row.content.width() + suffix_width <= base_content_width {
            row.content
        } else {
            let reduced_width = base_content_width.saturating_sub(suffix_width);
            if reduced_width == 0 {
                Line::default()
            } else {
                let (re_wrapped, _) =
                    word_wrap_line_with_joiners(&row.content, RtOptions::new(reduced_width));
                re_wrapped.into_iter().next().unwrap_or_else(Line::default)
            }
        };

        let link_source = crate::scrollback::types::LinkSource {
            line_index: row.logical_idx,
            columns: row.source_start..row.source_start + final_content.width(),
            display_start: prefix_width,
        };
        let mut spans = Vec::new();
        if has_visible_prefix {
            spans.push(Span::styled(row.line_prefix, prefix_style));
        }
        spans.extend(final_content.spans.into_iter().map(|s| Span {
            content: s.content.to_string().into(),
            style: s.style,
        }));
        let content_start = if has_visible_prefix { 1 } else { 0 };
        let content_end = spans.len();
        spans.push(Span::styled(suffix.to_owned(), suffix_style));

        let mut line = BlockLine {
            link_source: Some(link_source),
            content: Line::from(spans),
            selectable: if content_start < content_end {
                Selectable::Spans(content_start..content_end)
            } else {
                Selectable::Spans(content_start..content_start)
            },
            selection_range: Some(USER_PROMPT_BODY_RANGE),
            joiner: row.block_line.joiner,
            ..Default::default()
        };
        if let Some(c) = band {
            line = line.with_background(c);
        }
        line
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_all_body_lines(
        &self,
        prefix: &str,
        prefix_width: usize,
        has_visible_prefix: bool,
        base_content_width: usize,
        prefix_style: Style,
        text_style: Style,
        skill_style: Style,
        band: Option<ratatui::style::Color>,
    ) -> Vec<WrappedBodyLine> {
        let with_band = |line: BlockLine| -> BlockLine {
            match band {
                Some(c) => line.with_background(c),
                None => line,
            }
        };

        let mut all_lines: Vec<WrappedBodyLine> = Vec::new();
        let logical_lines: Vec<&str> = self.text.lines().collect();

        for (logical_idx, line_text) in logical_lines.iter().enumerate() {
            if line_text.is_empty() {
                let indent = " ".repeat(prefix_width);
                let line_prefix = if logical_idx == 0 {
                    prefix.to_string()
                } else {
                    indent
                };
                let spans = if has_visible_prefix {
                    vec![Span::styled(line_prefix.clone(), prefix_style)]
                } else {
                    Vec::new()
                };
                let block_line = with_band(BlockLine {
                    link_source: Some(crate::scrollback::types::LinkSource {
                        line_index: logical_idx,
                        columns: 0..0,
                        display_start: prefix_width,
                    }),
                    selectable: if has_visible_prefix {
                        Selectable::Spans(1..1)
                    } else {
                        Selectable::All
                    },
                    selection_range: Some(USER_PROMPT_BODY_RANGE),
                    content: Line::from(spans),
                    ..Default::default()
                });
                all_lines.push(WrappedBodyLine {
                    block_line,
                    content: Line::default(),
                    line_prefix,
                    logical_idx,
                    source_start: 0,
                    soft_wrapped: false,
                });
                continue;
            }

            let content_line = if self.skill_token_ranges.is_empty() {
                Line::from(Span::styled(line_text.to_string(), text_style))
            } else {
                debug_assert!(
                    self.text
                        .as_bytes()
                        .as_ptr_range()
                        .contains(&line_text.as_ptr()),
                    "line_text must be a subslice of self.text"
                );
                let line_start = line_text.as_ptr() as usize - self.text.as_ptr() as usize;
                token_styled_line(
                    line_text,
                    line_start,
                    &self.skill_token_ranges,
                    skill_style,
                    text_style,
                )
            };
            let (wrapped, wrap_joiners) =
                word_wrap_line_with_joiners(&content_line, RtOptions::new(base_content_width));
            let wrapped_count = wrapped.len();
            let mut source_column = 0;

            for (wrap_idx, (wrapped_line, wrap_joiner)) in
                wrapped.into_iter().zip(wrap_joiners).enumerate()
            {
                let is_first_line = logical_idx == 0 && wrap_idx == 0;
                let line_prefix = if is_first_line {
                    prefix.to_string()
                } else {
                    " ".repeat(prefix_width)
                };
                let joiner = if is_first_line || wrap_idx == 0 {
                    None
                } else {
                    wrap_joiner
                };
                source_column += joiner.as_deref().map_or(0, UnicodeWidthStr::width);
                let source_start = source_column;
                source_column += wrapped_line.width();

                let owned_content_spans: Vec<Span<'static>> = wrapped_line
                    .spans
                    .into_iter()
                    .map(|s| Span::styled(s.content.into_owned(), s.style))
                    .collect();
                let mut spans = Vec::with_capacity(
                    owned_content_spans.len() + usize::from(has_visible_prefix),
                );
                if has_visible_prefix {
                    spans.push(Span::styled(line_prefix.clone(), prefix_style));
                }
                spans.extend(owned_content_spans.iter().cloned());
                let content_end = spans.len();
                let block_line = with_band(BlockLine {
                    link_source: Some(crate::scrollback::types::LinkSource {
                        line_index: logical_idx,
                        columns: source_start..source_column,
                        display_start: prefix_width,
                    }),
                    content: Line::from(spans),
                    selectable: if has_visible_prefix {
                        Selectable::Spans(1..content_end)
                    } else {
                        Selectable::All
                    },
                    selection_range: Some(USER_PROMPT_BODY_RANGE),
                    joiner,
                    ..Default::default()
                });
                all_lines.push(WrappedBodyLine {
                    block_line,
                    content: Line::from(owned_content_spans),
                    line_prefix,
                    logical_idx,
                    source_start,
                    soft_wrapped: wrap_idx + 1 < wrapped_count,
                });
            }
        }

        if all_lines.is_empty() {
            let trimmed = prefix.trim().to_string();
            let block_line = with_band(BlockLine {
                content: Line::from(Span::styled(trimmed.clone(), prefix_style)),
                selectable: Selectable::All,
                selection_range: Some(USER_PROMPT_BODY_RANGE),
                ..Default::default()
            });
            all_lines.push(WrappedBodyLine {
                block_line,
                content: Line::default(),
                line_prefix: trimmed,
                logical_idx: 0,
                source_start: 0,
                soft_wrapped: false,
            });
        }

        all_lines
    }
}

impl BlockContent for UserPromptBlock {
    fn output(&self, ctx: &BlockContext) -> BlockOutput {
        let mode_cap = match ctx.mode {
            DisplayMode::Expanded => None,
            DisplayMode::Collapsed | DisplayMode::Truncated => {
                if self.delegated_from.is_some() {
                    Some(DELEGATED_COLLAPSED_TOTAL_LINES)
                } else {
                    Some(COLLAPSED_MAX_LINES)
                }
            }
        };
        let budget_cap = ctx.max_lines.map(|n| usize::from(n.max(1)));
        let effective_max_lines = match (mode_cap, budget_cap) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let show_expanded_fold_cue =
            ctx.mode == DisplayMode::Expanded && effective_max_lines.is_none();

        let prompt_cfg = &ctx.appearance.scrollback.blocks.prompt;
        let compact = ctx.appearance.prompt.compact;
        let lines = self.wrap_prompt_lines(
            ctx.width,
            effective_max_lines,
            prompt_cfg.show_prefix && !compact,
            ctx.is_selected,
            show_expanded_fold_cue,
        );

        BlockOutput { lines }
    }

    fn accent(&self, _ctx: &BlockContext) -> Option<AccentStyle> {
        if self.delegated_from.is_some() {
            let theme = Theme::current();
            let color = match theme.accent_assistant {
                ratatui::style::Color::Reset => ratatui::style::Color::Magenta,
                c => c,
            };
            Some(AccentStyle::static_color(color))
        } else {
            None
        }
    }

    fn estimate_extra_rows(&self) -> u16 {
        u16::from(self.delegated_from.is_some())
    }

    fn accent_background(&self, _ctx: &BlockContext) -> bool {
        true // fill accent column with block bg so it matches content
    }

    fn background(&self, ctx: &BlockContext) -> BlockBackground {
        ctx.appearance.scrollback.blocks.prompt.bg
    }

    fn has_vpad_for(&self, appearance: &AppearanceConfig) -> bool {
        appearance.scrollback.blocks.prompt.vpad && !appearance.prompt.compact
    }

    fn has_raw_mode(&self) -> bool {
        false
    }

    fn is_foldable(&self) -> bool {
        // Estimate visual line count to catch long single-line prompts that
        // wrap past the limit. Uses a conservative content width (terminal
        // width minus prefix/padding); at wider terminals we may slightly
        // over-report foldability, which is harmless.
        const MIN_CONTENT_WIDTH: usize = 60;
        let max_body = if self.delegated_from.is_some() {
            DELEGATED_COLLAPSED_BODY_LINES
        } else {
            COLLAPSED_MAX_LINES
        };
        let mut visual_lines = 0usize;
        for line in self.text.lines() {
            let w = line.width();
            visual_lines += if w == 0 {
                1
            } else {
                w.div_ceil(MIN_CONTENT_WIDTH)
            };
            if visual_lines > max_body {
                return true;
            }
        }
        false
    }

    fn default_display_mode(&self) -> DisplayMode {
        if self.is_foldable() {
            DisplayMode::Collapsed
        } else {
            DisplayMode::Expanded
        }
    }

    fn next_fold_mode(&self, current: DisplayMode, _is_running: bool) -> DisplayMode {
        match current {
            DisplayMode::Collapsed | DisplayMode::Truncated => DisplayMode::Expanded,
            DisplayMode::Expanded => DisplayMode::Collapsed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to get line text content (excluding styles)
    fn line_text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    fn test_ctx(mode: DisplayMode, width: u16, max_lines: Option<u16>) -> BlockContext {
        BlockContext {
            mode,
            is_running: false,
            width,
            raw: false,
            max_lines,
            appearance: AppearanceConfig::default(),
            is_selected: false,
            cwd: None,
        }
    }

    #[test]
    fn test_short_prompt_no_truncation() {
        let block = UserPromptBlock::new("hello");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        let expected = format!("{}hello", crate::glyphs::prompt_arrow());

        assert_eq!(lines.len(), 1);
        assert_eq!(line_text(&lines[0].content), expected);
    }

    #[test]
    fn test_short_prompt_with_max_lines() {
        let block = UserPromptBlock::new("hello");
        let lines = block.wrap_prompt_lines(80, Some(2), true, false, false);
        let expected = format!("{}hello", crate::glyphs::prompt_arrow());

        assert_eq!(lines.len(), 1);
        assert_eq!(line_text(&lines[0].content), expected);
        // No ellipsis because content fits
        assert!(!line_text(&lines[0].content).contains('\u{2026}'));
    }

    #[test]
    fn test_long_prompt_wraps() {
        let block = UserPromptBlock::new("this is a very long prompt that should wrap");
        let lines = block.wrap_prompt_lines(20, None, true, false, true);

        assert!(lines.len() > 1, "Should wrap to multiple lines");
        assert!(line_text(&lines[0].content).starts_with(crate::glyphs::prompt_arrow()));
        // Continuation lines have 2-space indent
        assert!(line_text(&lines[1].content).starts_with("  "));
    }

    #[test]
    fn test_truncation_uses_disclosure_footer_and_clean_ellipsis() {
        let block =
            UserPromptBlock::new("this is a very long prompt that should wrap to many lines");
        let lines = block.wrap_prompt_lines(20, Some(2), true, false, false);

        assert_eq!(lines.len(), 2);
        // Line 0 is the soft-wrapped preview ending with subtle `…`
        let preview = line_text(&lines[0].content);
        assert!(
            preview.ends_with('\u{2026}'),
            "Soft-wrapped preview line should end with ellipsis: {:?}",
            preview
        );
        // Line 1 is the dedicated non-selectable disclosure footer with exact visual count
        let footer = line_text(&lines[1].content);
        assert!(
            footer.contains(crate::glyphs::disclosure_closed()) && footer.contains("+3 lines"),
            "Expected dedicated disclosure footer, got: {:?}",
            footer
        );
        assert!(matches!(lines[1].selectable, Selectable::None));
    }

    #[test]
    fn test_ellipsis_fits_within_width() {
        // Create a prompt that wraps to many lines at narrow width
        let block = UserPromptBlock::new("aaaa bbbb cccc dddd eeee ffff");
        let width = 15; // Narrow width to force wrapping
        for budget in [1usize, 2, 3] {
            let lines = block.wrap_prompt_lines(width, Some(budget), true, false, false);
            assert_eq!(lines.len(), budget);

            for line in &lines {
                let text = line_text(&line.content);
                let col_width = text.width();
                assert!(
                    col_width <= width as usize,
                    "Line exceeds width {} (budget {}): {:?} ({})",
                    width,
                    budget,
                    text,
                    col_width
                );
            }
        }
        // Budget 1 falls back to inline ellipsis on the single line
        let one = block.wrap_prompt_lines(width, Some(1), true, false, false);
        assert!(line_text(&one[0].content).ends_with(" \u{2026}"));
    }

    #[test]
    fn test_bash_prompt_prefix() {
        let block = UserPromptBlock::bash("ls -la");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);

        assert_eq!(lines.len(), 1);
        assert!(line_text(&lines[0].content).starts_with("$ "));
    }

    #[test]
    fn skill_with_args_only_command_is_teal() {
        let block = UserPromptBlock::skill("/pr-workflow create a ticket for this");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 1);

        let theme = Theme::current();
        let spans = &lines[0].content.spans;
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1].content.as_ref(), "/pr-workflow");
        assert_eq!(spans[1].style.fg, Some(theme.accent_skill));
        assert_eq!(spans[2].content.as_ref(), " create a ticket for this");
        assert_eq!(spans[2].style.fg, Some(theme.text_primary));
    }

    #[test]
    fn skill_without_args_all_teal() {
        let block = UserPromptBlock::skill("/pr-workflow");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 1);

        let theme = Theme::current();
        let spans = &lines[0].content.spans;
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[1].content.as_ref(), "/pr-workflow");
        assert_eq!(spans[1].style.fg, Some(theme.accent_skill));
    }

    #[test]
    fn skill_multiline_only_first_token_teal() {
        let block = UserPromptBlock::skill("/foo bar\nbaz");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 2);

        let theme = Theme::current();
        let line0 = &lines[0].content.spans;
        assert_eq!(line0[1].content.as_ref(), "/foo");
        assert_eq!(line0[1].style.fg, Some(theme.accent_skill));
        assert_eq!(line0[2].content.as_ref(), " bar");
        assert_eq!(line0[2].style.fg, Some(theme.text_primary));

        let line1 = &lines[1].content.spans;
        assert_eq!(line1[1].content.as_ref(), "baz");
        assert_eq!(line1[1].style.fg, Some(theme.text_primary));
    }

    // --- Mid-text skill token styling (with_skill_tokens) ---

    #[test]
    fn mid_text_token_only_token_is_teal() {
        let text = "great /pr-workflow all good now";
        let block = UserPromptBlock::with_skill_tokens(text, vec![6..18]);
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 1);

        let theme = Theme::current();
        let spans = &lines[0].content.spans;
        assert_eq!(spans.len(), 4);
        assert_eq!(spans[1].content.as_ref(), "great ");
        assert_eq!(spans[1].style.fg, Some(theme.text_primary));
        assert_eq!(spans[2].content.as_ref(), "/pr-workflow");
        assert_eq!(spans[2].style.fg, Some(theme.accent_skill));
        assert_eq!(spans[3].content.as_ref(), " all good now");
        assert_eq!(spans[3].style.fg, Some(theme.text_primary));
    }

    #[test]
    fn invalid_token_ranges_are_dropped() {
        let text = "héllo /model now"; // 'é' is 2 bytes: "/model" = 7..13
        let block = UserPromptBlock::with_skill_tokens(
            text,
            vec![
                2..3,   // not a char boundary (inside 'é')
                40..50, // out of bounds
                9..9,   // empty
                7..13,  // valid token
                10..15, // overlaps the kept 7..13
            ],
        );
        assert_eq!(block.skill_token_ranges, vec![7..13]);
    }

    #[test]
    fn all_token_ranges_invalid_renders_plain() {
        let block = UserPromptBlock::with_skill_tokens("plain text", vec![100..200]);
        assert!(block.skill_token_ranges.is_empty());
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        let theme = Theme::current();
        assert_eq!(lines[0].content.spans[1].style.fg, Some(theme.text_primary));
    }

    #[test]
    fn test_multiline_input() {
        let block = UserPromptBlock::new("line one\nline two\nline three");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);

        assert_eq!(lines.len(), 3);
        assert!(line_text(&lines[0].content).starts_with(crate::glyphs::prompt_arrow()));
        assert!(line_text(&lines[1].content).starts_with("  ")); // continuation indent
        assert!(line_text(&lines[2].content).starts_with("  "));
    }

    #[test]
    fn test_multiline_truncated() {
        let block = UserPromptBlock::new("line one\nline two\nline three");
        let lines = block.wrap_prompt_lines(80, Some(2), true, false, false);

        assert_eq!(lines.len(), 2);
        // Line 0 is complete logical line 0 with no awkward inline ellipsis.
        assert_eq!(
            line_text(&lines[0].content),
            format!("{}line one", crate::glyphs::prompt_arrow())
        );
        // Line 1 is the dedicated disclosure footer with exact hidden count (2).
        assert_eq!(
            line_text(&lines[1].content),
            format!("  {} +2 lines", crate::glyphs::disclosure_closed())
        );
        assert!(matches!(lines[1].selectable, Selectable::None));
    }

    #[test]
    fn test_exact_fit_no_ellipsis() {
        // If content fits exactly in max_lines, no ellipsis needed
        let block = UserPromptBlock::new("short");
        let lines = block.wrap_prompt_lines(80, Some(1), true, false, false);

        assert_eq!(lines.len(), 1);
        assert!(!line_text(&lines[0].content).contains('\u{2026}'));
    }

    #[test]
    fn test_selected_prompt_uses_accent_color() {
        let block = UserPromptBlock::new("hello");
        let lines = block.wrap_prompt_lines(80, None, true, true, true);
        let expected = format!("{}hello", crate::glyphs::prompt_arrow());

        assert_eq!(lines.len(), 1);
        assert_eq!(line_text(&lines[0].content), expected);

        // Prefix always uses accent (or Cyan when accent_user is Reset for
        // terminal-native / NO_COLOR), never dim gray. Bold is minimal-only.
        let theme = Theme::current();
        let prefix_span = &lines[0].content.spans[0];
        let expected_fg = match theme.accent_user {
            ratatui::style::Color::Reset => Some(ratatui::style::Color::Cyan),
            c => Some(c),
        };
        assert_eq!(prefix_span.style.fg, expected_fg);
        assert!(!prefix_span.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn test_unselected_prompt_still_uses_accent_pointer() {
        let block = UserPromptBlock::new("hello");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);

        assert_eq!(lines.len(), 1);

        // Unselected no longer collapses onto gray_dim — same accent pointer
        // so user turns stay scannable in a long transcript.
        let theme = Theme::current();
        let prefix_span = &lines[0].content.spans[0];
        let expected_fg = match theme.accent_user {
            ratatui::style::Color::Reset => Some(ratatui::style::Color::Cyan),
            c => Some(c),
        };
        assert_eq!(prefix_span.style.fg, expected_fg);
        // Fullscreen (default test env): accent pointer, not bold.
        assert!(!prefix_span.style.add_modifier.contains(Modifier::BOLD));
        // Not the old unselected path (dim gray), unless the whole palette is
        // Reset (NO_COLOR / native grays), in which case Cyan still wins above.
        if !matches!(theme.gray_dim, ratatui::style::Color::Reset) {
            assert_ne!(prefix_span.style.fg, Some(theme.gray_dim));
        }
    }

    // --- Selection metadata tests ---

    #[test]
    fn test_prompt_lines_have_selection_range() {
        let block = UserPromptBlock::new("hello");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert!(
            lines
                .iter()
                .all(|l| l.selection_range == Some(USER_PROMPT_BODY_RANGE))
        );
    }

    #[test]
    fn test_prompt_prefix_excluded_from_selection() {
        let block = UserPromptBlock::new("hello");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 1);
        // Prefix is span 0, content starts at span 1
        match &lines[0].selectable {
            Selectable::Spans(range) => {
                assert_eq!(range.start, 1);
            }
            _ => panic!("Expected Selectable::Spans"),
        }
    }

    #[test]
    fn test_prompt_no_prefix_all_selectable() {
        let block = UserPromptBlock::new("hello");
        let lines = block.wrap_prompt_lines(80, None, false, false, true);
        assert_eq!(lines.len(), 1);
        assert!(matches!(lines[0].selectable, Selectable::All));
    }

    #[test]
    fn test_prompt_wrapped_lines_have_joiners() {
        let block = UserPromptBlock::new("this is a long prompt that should wrap");
        let lines = block.wrap_prompt_lines(15, None, true, false, true);
        assert!(lines.len() > 1);
        // First line: no joiner
        assert!(lines[0].joiner.is_none());
        // Continuation lines within same logical line: should have joiner
        assert!(lines.iter().skip(1).any(|l| l.joiner.is_some()));
    }

    #[test]
    fn test_prompt_multiline_joiners() {
        let block = UserPromptBlock::new("line one\nline two");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 2);
        // First line: no joiner
        assert!(lines[0].joiner.is_none());
        // Second line: also no joiner (hard break between logical lines)
        assert!(lines[1].joiner.is_none());
    }

    #[test]
    fn test_cron_prompt_prefix() {
        let block = UserPromptBlock::cron("/pr-babysit check");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 1);
        let text = line_text(&lines[0].content);
        assert!(
            text.starts_with("\u{21BB}  "),
            "Cron prompt should start with \u{21BB}, got: {text:?}"
        );
        assert!(text.contains("/pr-babysit check"));
    }

    #[test]
    fn test_bash_prefix_excluded_from_selection() {
        let block = UserPromptBlock::bash("ls -la");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 1);
        match &lines[0].selectable {
            Selectable::Spans(range) => {
                assert_eq!(range.start, 1);
            }
            _ => panic!("Expected Selectable::Spans"),
        }
    }

    #[test]
    fn test_continuation_indent_excluded_from_selection() {
        let block = UserPromptBlock::new("line one\nline two");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert_eq!(lines.len(), 2);
        // Both lines should exclude their prefix/indent
        for line in &lines {
            match &line.selectable {
                Selectable::Spans(range) => {
                    assert_eq!(range.start, 1);
                }
                _ => panic!("Expected Selectable::Spans"),
            }
        }
    }

    // --- Fold behavior tests ---

    #[test]
    fn test_short_prompt_not_foldable() {
        let block = UserPromptBlock::new("hello");
        assert!(!block.is_foldable());
        assert_eq!(block.default_display_mode(), DisplayMode::Expanded);
    }

    #[test]
    fn test_three_line_prompt_not_foldable() {
        let block = UserPromptBlock::new("one\ntwo\nthree");
        assert!(!block.is_foldable());
        assert_eq!(block.default_display_mode(), DisplayMode::Expanded);
    }

    #[test]
    fn test_four_line_prompt_is_foldable() {
        let block = UserPromptBlock::new("one\ntwo\nthree\nfour");
        assert!(block.is_foldable());
        assert_eq!(block.default_display_mode(), DisplayMode::Collapsed);
    }

    #[test]
    fn test_long_single_line_is_foldable() {
        // A single line long enough to wrap past 3 visual lines at 60-char width
        let long_line = "a ".repeat(120); // 240 chars → 4 visual lines at 60
        let block = UserPromptBlock::new(long_line);
        assert!(block.is_foldable());
        assert_eq!(block.default_display_mode(), DisplayMode::Collapsed);
    }

    #[test]
    fn test_short_single_line_not_foldable() {
        // A single line that fits in 3 visual lines at 60-char width
        let short_line = "a ".repeat(60); // 120 chars → 2 visual lines at 60
        let block = UserPromptBlock::new(short_line);
        assert!(!block.is_foldable());
    }

    #[test]
    fn test_fold_toggle_collapsed_to_expanded() {
        let block = UserPromptBlock::new("one\ntwo\nthree\nfour");
        assert_eq!(
            block.next_fold_mode(DisplayMode::Collapsed, false),
            DisplayMode::Expanded
        );
    }

    #[test]
    fn test_fold_toggle_expanded_to_collapsed() {
        let block = UserPromptBlock::new("one\ntwo\nthree\nfour");
        assert_eq!(
            block.next_fold_mode(DisplayMode::Expanded, false),
            DisplayMode::Collapsed
        );
    }

    #[test]
    fn test_fold_toggle_truncated_to_expanded() {
        let block = UserPromptBlock::new("one\ntwo\nthree\nfour");
        assert_eq!(
            block.next_fold_mode(DisplayMode::Truncated, false),
            DisplayMode::Expanded
        );
    }

    #[test]
    fn user_prompt_bold_only_in_minimal() {
        let theme = Theme::current();
        let (prefix, body, skill) = UserPromptBlock::prompt_styles(&theme, true);
        assert!(prefix.add_modifier.contains(Modifier::BOLD));
        assert!(body.add_modifier.contains(Modifier::BOLD));
        assert!(skill.add_modifier.contains(Modifier::BOLD));

        let (prefix, body, skill) = UserPromptBlock::prompt_styles(&theme, false);
        assert!(!prefix.add_modifier.contains(Modifier::BOLD));
        assert!(!body.add_modifier.contains(Modifier::BOLD));
        assert!(!skill.add_modifier.contains(Modifier::BOLD));

        // Default unit-test env is fullscreen (lock off).
        let block = UserPromptBlock::new("hello");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        let spans = &lines[0].content.spans;
        assert!(!spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert!(!spans[1].style.add_modifier.contains(Modifier::BOLD));
    }

    /// Pure band logic (no global `terminal_native_lock` — that races other
    /// tests that call `Theme::current()` without the theme test mutex).
    #[test]
    fn prompt_band_color_native_vs_rgb() {
        use ratatui::style::Color;

        let theme = Theme::grownight();
        assert_eq!(
            UserPromptBlock::prompt_band_color_for(&theme, false, true),
            Some(Color::DarkGray)
        );
        assert_eq!(
            UserPromptBlock::prompt_band_color_for(&theme, true, true),
            Some(Color::Gray)
        );
        // RGB theme: band follows bg_light.
        assert_eq!(
            UserPromptBlock::prompt_band_color_for(&theme, false, false),
            Some(theme.bg_light)
        );
        // Terminal-native palette: bg_light is Reset → no RGB band when not
        // in native mode; native mode still uses the ANSI elevated slots.
        let native = Theme::terminal_default();
        assert_eq!(
            UserPromptBlock::prompt_band_color_for(&native, false, false),
            None
        );
        assert_eq!(
            UserPromptBlock::prompt_band_color_for(&native, false, true),
            Some(Color::DarkGray)
        );
    }

    /// Applied band is semantic (not a panel) so minimal `flat_background`
    /// keeps it. Does not toggle process-global native lock.
    #[test]
    fn user_prompt_band_is_semantic_not_panel() {
        let block = UserPromptBlock::new("scan me");
        let lines = block.wrap_prompt_lines(80, None, true, false, true);
        assert!(
            !lines[0].background_is_panel,
            "band must be semantic so flat_background keeps it"
        );
        // Whatever Theme::current() is this moment, wrap used the same source
        // for band selection (same process, no lock toggle in this test).
        let theme = Theme::current();
        assert_eq!(
            lines[0].background,
            UserPromptBlock::prompt_band_color_for(
                &theme,
                false,
                crate::theme::cache::terminal_native_locked(),
            )
        );
    }

    #[test]
    fn delegated_prompt_renders_compact_two_line_collapse_and_disclosure_glyphs() {
        let block = UserPromptBlock::delegated("Title: Audit U03\nline2\nline3\nline4", "main")
            .with_delegated_agent(Some("explore".into()));

        assert!(block.is_foldable());
        assert_eq!(block.default_display_mode(), DisplayMode::Collapsed);
        assert_eq!(block.estimate_extra_rows(), 1);
        assert_eq!(block.collapsed_body_line_cap(), 1);
        assert_eq!(block.copy_text(), "Title: Audit U03\nline2\nline3\nline4");

        let ctx_expanded = test_ctx(DisplayMode::Expanded, 80, None);
        assert!(
            block.accent(&ctx_expanded).is_some(),
            "delegated prompt must carry accent stripe"
        );

        // Collapsed: 2 content lines (header with `▸` & exact hidden count + 1 clean preview line).
        let collapsed = block.output(&test_ctx(DisplayMode::Collapsed, 80, None)).lines;
        assert_eq!(collapsed.len(), 2);
        assert_eq!(
            line_text(&collapsed[0].content),
            format!(
                "{} Delegated from main \u{2192} explore \u{00B7} +3 lines",
                crate::glyphs::disclosure_closed()
            )
        );
        assert!(matches!(collapsed[0].selectable, Selectable::None));
        assert_eq!(line_text(&collapsed[1].content), "  Title: Audit U03");

        // Expanded: header switches to `▾` + all 4 body lines.
        let expanded = block.output(&ctx_expanded).lines;
        assert_eq!(expanded.len(), 5);
        assert_eq!(
            line_text(&expanded[0].content),
            format!(
                "{} Delegated from main \u{2192} explore",
                crate::glyphs::disclosure_open()
            )
        );
        assert_eq!(line_text(&expanded[4].content), "  line4");

        // Single-line non-foldable delegated prompt keeps `↳` with no fold count.
        let same_agent = UserPromptBlock::delegated("brief task", "main");
        assert!(!same_agent.is_foldable());
        let same_lines = same_agent.output(&ctx_expanded).lines;
        assert_eq!(same_lines.len(), 2);
        assert_eq!(line_text(&same_lines[0].content), "\u{21B3} Delegated from main");
    }

    #[test]
    fn delegated_header_clamps_gracefully_and_preserves_fold_count_on_narrow_width() {
        let block = UserPromptBlock::delegated(
            "first paragraph\nsecond paragraph\nthird paragraph",
            "main",
        )
        .with_delegated_agent(Some("software-engineering/software-architect".into()));

        // Width 54 cannot fit full `software-engineering/software-architect` + count (74 cols),
        // so it drops the namespace prefix while preserving full `software-architect` and `· +2 lines`.
        let lines = block.output(&test_ctx(DisplayMode::Collapsed, 54, None)).lines;
        let header = line_text(&lines[0].content);
        assert!(
            header.width() <= 54,
            "narrow delegated header must fit width 54, got {:?} ({})",
            header,
            header.width()
        );
        assert!(
            header.contains("software-architect") && header.contains("+2 lines"),
            "narrow header should preserve short role and fold count: {:?}",
            header
        );

        // Even narrower width 42 clips the role gracefully while STILL keeping `▸ Delegated` and `+2 lines`.
        let tighter = block.output(&test_ctx(DisplayMode::Collapsed, 42, None)).lines;
        let tight_header = line_text(&tighter[0].content);
        assert!(tight_header.width() <= 42, "{tight_header:?}");
        assert!(
            tight_header.starts_with(crate::glyphs::disclosure_closed())
                && tight_header.contains("+2 lines"),
            "tighter header must still keep disclosure glyph and fold count: {tight_header:?}"
        );
    }

    #[test]
    fn prompt_output_honors_sticky_max_lines_and_counts_wrapped_visual_lines_accurately() {
        // Two long logical lines that each wrap to 3 visual lines at width 32 (6 total visual lines).
        let text = format!(
            "{}\n{}",
            "word ".repeat(15).trim(),
            "more ".repeat(15).trim()
        );
        let delegated = UserPromptBlock::delegated(text.clone(), "main")
            .with_delegated_agent(Some("coder".into()));
        let full_body_lines = delegated
            .output(&test_ctx(DisplayMode::Expanded, 32, None))
            .lines
            .len()
            - 1;
        assert!(full_body_lines >= 4, "precondition: wraps into >= 4 visual lines");

        // Default collapsed delegated prompt counts ALL wrapped visual lines (not just logical lines).
        let collapsed = delegated
            .output(&test_ctx(DisplayMode::Collapsed, 32, None))
            .lines;
        assert_eq!(collapsed.len(), 2);
        assert!(
            line_text(&collapsed[0].content).contains(&format!("+{} lines", full_body_lines - 1)),
            "expected exact wrapped hidden count {}, got {:?}",
            full_body_lines - 1,
            line_text(&collapsed[0].content)
        );
        assert!(line_text(&collapsed[1].content).ends_with('\u{2026}'));

        // Tight sticky budget (`max_lines = Some(1)`) must fit strictly in 1 line with full count.
        let tight = delegated
            .output(&test_ctx(DisplayMode::Collapsed, 32, Some(1)))
            .lines;
        assert_eq!(tight.len(), 1);
        assert!(
            line_text(&tight[0].content).contains(&format!("+{} lines", full_body_lines)),
            "tight sticky header must report all {full_body_lines} hidden lines: {:?}",
            line_text(&tight[0].content)
        );

        // Ordinary prompt: collapsed uses 2 body preview lines + dedicated `▸ +N lines` footer;
        // expanded uses full body + dedicated `▾ Collapse` footer; sticky `max_lines = Some(2)` fits 2 lines.
        let ordinary = UserPromptBlock::new(text);
        let ord_collapsed = ordinary
            .output(&test_ctx(DisplayMode::Collapsed, 32, None))
            .lines;
        assert_eq!(ord_collapsed.len(), 3);
        assert!(
            line_text(&ord_collapsed[2].content)
                .contains(&format!("{} +{} lines", crate::glyphs::disclosure_closed(), full_body_lines - 2)),
            "expected exact wrapped hidden count {}, got {:?}",
            full_body_lines - 2,
            line_text(&ord_collapsed[2].content)
        );
        assert!(matches!(ord_collapsed[2].selectable, Selectable::None));

        let ord_sticky_2 = ordinary
            .output(&test_ctx(DisplayMode::Collapsed, 32, Some(2)))
            .lines;
        assert_eq!(ord_sticky_2.len(), 2);
        assert!(line_text(&ord_sticky_2[1].content).contains(&format!("+{} lines", full_body_lines - 1)));

        let ord_expanded = ordinary
            .output(&test_ctx(DisplayMode::Expanded, 32, None))
            .lines;
        assert_eq!(ord_expanded.len(), full_body_lines + 1);
        assert_eq!(
            line_text(&ord_expanded.last().unwrap().content),
            format!("  {} Collapse", crate::glyphs::disclosure_open())
        );
        assert!(matches!(ord_expanded.last().unwrap().selectable, Selectable::None));
    }

    #[test]
    fn collapsed_user_and_delegated_estimates_match_exact_desired_height_for_sticky_headers() {
        use crate::render::Renderable;
        use crate::scrollback::block::RenderBlock;
        use crate::scrollback::entry::ScrollbackEntry;
        use crate::scrollback::wrappers::EntryRenderer;

        let theme = Theme::current();
        let long_text = "Title: 冻结 U03 本地导入双档对照\n从当前工作树继续 OpenSpec U03，单独负责官方 SDK5/API12 双档复现夹具和基线。\n第三行细节。\n第四行细节。\n第五行细节。";

        for block in [
            RenderBlock::UserPrompt(
                UserPromptBlock::delegated(long_text, "main")
                    .with_delegated_agent(Some("software-engineering/coder".into())),
            ),
            RenderBlock::UserPrompt(UserPromptBlock::new(long_text)),
        ] {
            let entry = ScrollbackEntry::new(block);
            assert_eq!(entry.display_mode, DisplayMode::Collapsed);
            let renderer = EntryRenderer::new(&entry, &theme);
            let est = renderer.estimate_height(100);
            let exact = renderer.desired_height(100);
            assert_eq!(
                est, exact,
                "collapsed prompt estimate ({est}) must match exact desired height ({exact}) so unmeasured sticky headers never clip"
            );
        }
    }
}
