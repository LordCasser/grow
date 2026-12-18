//! Native terminal rendering for command output.
//!
//! Bash/terminal tool output arrives as a raw PTY byte stream that can contain
//! ANSI SGR (colors/styles), cursor movement, line erases, and carriage returns
//! (progress bars rewriting a line). ratatui paints text verbatim and does not
//! interpret these, so without this module the scrollback shows literal escape
//! codes like `[1m[36m`.
//!
//! [`render_terminal_lines`] feeds the stream through a minimal, column-addressed
//! VTE emulator (built on the `vte` parser) and produces styled
//! [`Line`]s plus de-escaped plain text — what a terminal would actually
//! display. Each row is a cell grid indexed by terminal display column, tracking
//! extended Unicode grapheme clusters, double-width CJK/emoji spacer cells, and
//! split-wide overwrite/erase sanitization so cursor positioning matches real
//! VT100/xterm and Ratatui's buffer layout.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;
use vte::{Params, Parser, Perform};

use crate::theme::color_support::quantize;

/// Bound transcript growth against pathological cursor jumps. Tool output is
/// already truncated upstream; these only guard against escape-code abuse.
const MAX_ROWS: usize = 50_000;
const MAX_COLS: usize = 8_192;

/// A single rendered transcript line: styled spans plus de-escaped plain text.
pub struct RenderedLine {
    pub line: Line<'static>,
    pub plain: String,
}

/// Parse a raw terminal stream (ANSI SGR + cursor/erase + carriage return) into
/// styled lines. `base` is the default style for text without an SGR override.
///
/// Deterministic and idempotent: a fresh emulator per call, safe to invoke from
/// both the render path and the height-cache path.
pub fn render_terminal_lines(raw: &str, base: Style) -> Vec<RenderedLine> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut sink = TermSink::new(base);
    let mut parser = Parser::new();
    parser.advance(&mut sink, raw.as_bytes());
    sink.finish()
}

/// De-escaped, cursor-resolved plain text of a terminal stream, for
/// clipboard/search. Lines are joined with `\n`.
pub fn render_terminal_plain(raw: &str) -> String {
    render_terminal_lines(raw, Style::default())
        .into_iter()
        .map(|rl| rl.plain)
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GridCell {
    /// Unwritten or erased column cell, rendered as `' '` with its background/erase style.
    Blank(Style),
    /// Leading cell of a 1-column or 2-column extended grapheme cluster.
    Grapheme {
        text: String,
        style: Style,
        width: u8,
    },
    /// Right-half placeholder cell at `col + 1` of a 2-column grapheme.
    WideSpacer(Style),
}

impl GridCell {
    fn style(&self) -> Style {
        match self {
            Self::Blank(s) | Self::WideSpacer(s) => *s,
            Self::Grapheme { style, .. } => *style,
        }
    }
}

/// When column `col` is about to be overwritten or becomes an erase boundary,
/// replace any orphaned partner half of a split 2-column grapheme with `Blank`.
fn clear_split_wide_at(line: &mut [GridCell], col: usize) {
    if col >= line.len() {
        return;
    }
    match &line[col] {
        GridCell::WideSpacer(_) => {
            let s = if col > 0 {
                let left_style = line[col - 1].style();
                line[col - 1] = GridCell::Blank(left_style);
                left_style
            } else {
                line[col].style()
            };
            line[col] = GridCell::Blank(s);
        }
        GridCell::Grapheme {
            width: 2, style, ..
        } => {
            let s = *style;
            if col + 1 < line.len() && matches!(line[col + 1], GridCell::WideSpacer(_)) {
                line[col + 1] = GridCell::Blank(s);
            }
        }
        _ => {}
    }
}

struct TermSink {
    base: Style,
    cur: Style,
    rows: Vec<Vec<GridCell>>,
    row: usize,
    col: usize,
    /// `(row, base_col)` of the most recently written base grapheme cell,
    /// cleared whenever explicit cursor movement or line/display erase occurs.
    last_cluster: Option<(usize, usize)>,
}

impl TermSink {
    fn new(base: Style) -> Self {
        Self {
            base,
            cur: base,
            rows: vec![Vec::new()],
            row: 0,
            col: 0,
            last_cluster: None,
        }
    }

    fn ensure_row(&mut self) {
        if self.row >= MAX_ROWS {
            self.row = MAX_ROWS - 1;
        }
        while self.rows.len() <= self.row {
            self.rows.push(Vec::new());
        }
    }

    fn try_append_to_last_cluster(&mut self, ch: char) -> bool {
        let Some((last_row, base_col)) = self.last_cluster else {
            return false;
        };
        if last_row != self.row || last_row >= self.rows.len() {
            return false;
        }
        let Some(GridCell::Grapheme {
            text,
            style,
            width: old_width,
        }) = self.rows[self.row].get(base_col)
        else {
            return false;
        };

        let mut candidate = String::with_capacity(text.len() + ch.len_utf8());
        candidate.push_str(text);
        candidate.push(ch);
        if candidate.graphemes(true).count() != 1 {
            return false;
        }

        let base_style = *style;
        let old_width = *old_width;
        let raw_w = candidate.width();
        let mut new_width: u8 = if raw_w >= 2 { 2 } else { 1 };
        if base_col + usize::from(new_width) > MAX_COLS {
            new_width = 1;
        }

        let blank = GridCell::Blank(self.base);
        let line = &mut self.rows[self.row];
        if old_width == 1 && new_width == 2 {
            if line.len() < base_col + 2 {
                line.resize(base_col + 2, blank);
            }
            clear_split_wide_at(line, base_col + 1);
            line[base_col] = GridCell::Grapheme {
                text: candidate,
                style: base_style,
                width: 2,
            };
            line[base_col + 1] = GridCell::WideSpacer(base_style);
        } else if old_width == 2 && new_width == 1 {
            if base_col + 1 < line.len() && matches!(line[base_col + 1], GridCell::WideSpacer(_)) {
                line[base_col + 1] = blank;
            }
            line[base_col] = GridCell::Grapheme {
                text: candidate,
                style: base_style,
                width: 1,
            };
        } else {
            line[base_col] = GridCell::Grapheme {
                text: candidate,
                style: base_style,
                width: new_width,
            };
        }

        self.col = base_col + usize::from(new_width);
        self.last_cluster = Some((self.row, base_col));
        true
    }

    fn put(&mut self, ch: char) {
        if self.try_append_to_last_cluster(ch) {
            return;
        }

        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let raw_w = s.width();
        if raw_w == 0 {
            // Standalone zero-width / orphan combining code point with no base
            // cell to attach to: do not clobber the current cell or advance col.
            return;
        }

        let cell_width: u8 = if raw_w >= 2 { 2 } else { 1 };
        if self.col + usize::from(cell_width) > MAX_COLS {
            self.last_cluster = None;
            return;
        }

        self.ensure_row();
        let blank = GridCell::Blank(self.base);
        let need_len = self.col + usize::from(cell_width);
        let line = &mut self.rows[self.row];
        if line.len() < need_len {
            line.resize(need_len, blank);
        }

        clear_split_wide_at(line, self.col);
        if cell_width == 2 {
            clear_split_wide_at(line, self.col + 1);
        }

        let base_col = self.col;
        line[base_col] = GridCell::Grapheme {
            text: s.to_owned(),
            style: self.cur,
            width: cell_width,
        };
        if cell_width == 2 {
            line[base_col + 1] = GridCell::WideSpacer(self.cur);
        }
        self.col = base_col + usize::from(cell_width);
        self.last_cluster = Some((self.row, base_col));
    }

    fn newline(&mut self) {
        self.row += 1;
        self.col = 0;
        self.last_cluster = None;
        self.ensure_row();
    }

    fn erase_line(&mut self, mode: u16) {
        self.last_cluster = None;
        self.ensure_row();
        let blank = GridCell::Blank(self.base);
        let line = &mut self.rows[self.row];
        match mode {
            0 => {
                if self.col < line.len() {
                    clear_split_wide_at(line, self.col);
                }
                line.truncate(self.col.min(line.len()));
            }
            1 => {
                let end = (self.col + 1).min(line.len());
                if end > 0 {
                    clear_split_wide_at(line, end - 1);
                }
                line[..end].fill(blank);
            }
            2 => line.clear(),
            _ => {}
        }
    }

    fn erase_display(&mut self, mode: u16) {
        self.last_cluster = None;
        match mode {
            0 => {
                self.ensure_row();
                let line = &mut self.rows[self.row];
                if self.col < line.len() {
                    clear_split_wide_at(line, self.col);
                }
                let len = line.len();
                line.truncate(self.col.min(len));
                self.rows.truncate(self.row + 1);
            }
            2 | 3 => {
                self.rows.clear();
                self.rows.push(Vec::new());
                self.row = 0;
                self.col = 0;
            }
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.cur = self.base;
            return;
        }
        let groups: Vec<&[u16]> = params.iter().collect();
        let mut i = 0;
        while i < groups.len() {
            let code = groups[i].first().copied().unwrap_or(0);
            match code {
                0 => self.cur = self.base,
                1 => self.cur = self.cur.add_modifier(Modifier::BOLD),
                2 => self.cur = self.cur.add_modifier(Modifier::DIM),
                3 => self.cur = self.cur.add_modifier(Modifier::ITALIC),
                4 => self.cur = self.cur.add_modifier(Modifier::UNDERLINED),
                7 => self.cur = self.cur.add_modifier(Modifier::REVERSED),
                22 => self.cur = self.cur.remove_modifier(Modifier::BOLD | Modifier::DIM),
                23 => self.cur = self.cur.remove_modifier(Modifier::ITALIC),
                24 => self.cur = self.cur.remove_modifier(Modifier::UNDERLINED),
                27 => self.cur = self.cur.remove_modifier(Modifier::REVERSED),
                30..=37 => self.cur.fg = Some(quantize(ansi16(code - 30))),
                39 => self.cur.fg = self.base.fg,
                40..=47 => self.cur.bg = Some(quantize(ansi16(code - 40))),
                49 => self.cur.bg = self.base.bg,
                90..=97 => self.cur.fg = Some(quantize(ansi16_bright(code - 90))),
                100..=107 => self.cur.bg = Some(quantize(ansi16_bright(code - 100))),
                38 => {
                    if let Some(c) = ext_color(&groups, &mut i) {
                        self.cur.fg = Some(quantize(c));
                    }
                }
                48 => {
                    if let Some(c) = ext_color(&groups, &mut i) {
                        self.cur.bg = Some(quantize(c));
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn finish(mut self) -> Vec<RenderedLine> {
        // `str::lines()` ignores a single trailing newline; mirror that so a
        // command ending in `\n` does not gain a spurious blank line.
        if self.rows.last().is_some_and(|r| r.is_empty()) {
            self.rows.pop();
        }
        let base = self.base;
        self.rows
            .into_iter()
            .map(|cells| row_to_line(cells, base))
            .collect()
    }
}

impl Perform for TermSink {
    fn print(&mut self, c: char) {
        self.put(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' | 0x0b | 0x0c => self.newline(),
            b'\r' => {
                self.col = 0;
                self.last_cluster = None;
            }
            b'\t' => {
                self.col = ((self.col / 8 + 1) * 8).min(MAX_COLS);
                self.last_cluster = None;
            }
            0x08 => {
                self.col = self.col.saturating_sub(1);
                self.last_cluster = None;
            }
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &Params,
        _intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        match action {
            'm' => self.apply_sgr(params),
            'K' => self.erase_line(first_param(params, 0)),
            'J' => self.erase_display(first_param(params, 0)),
            'A' => {
                self.row = self.row.saturating_sub(first_param(params, 1) as usize);
                self.last_cluster = None;
            }
            'B' => {
                let n = first_param(params, 1) as usize;
                self.row = (self.row + n).min(self.rows.len().saturating_sub(1));
                self.last_cluster = None;
            }
            'C' => {
                self.col = (self.col + first_param(params, 1) as usize).min(MAX_COLS);
                self.last_cluster = None;
            }
            'D' => {
                self.col = self.col.saturating_sub(first_param(params, 1) as usize);
                self.last_cluster = None;
            }
            'G' => {
                self.col = (first_param(params, 1) as usize)
                    .saturating_sub(1)
                    .min(MAX_COLS);
                self.last_cluster = None;
            }
            _ => {}
        }
    }
}

/// First parameter value, substituting `default` for a missing or `0` value
/// (CSI cursor ops treat `0` as `1`; erase ops pass `0` as the default).
fn first_param(params: &Params, default: u16) -> u16 {
    match params.iter().next().and_then(|p| p.first().copied()) {
        Some(0) | None => default,
        Some(v) => v,
    }
}

/// Map a 0-7 ANSI color index to a named ratatui color.
fn ansi16(n: u16) -> Color {
    match n {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        _ => Color::Gray,
    }
}

/// Map a 0-7 bright ANSI color index to a named ratatui color.
fn ansi16_bright(n: u16) -> Color {
    match n {
        0 => Color::DarkGray,
        1 => Color::LightRed,
        2 => Color::LightGreen,
        3 => Color::LightYellow,
        4 => Color::LightBlue,
        5 => Color::LightMagenta,
        6 => Color::LightCyan,
        _ => Color::White,
    }
}

/// Resolve an extended color (`38`/`48`) in either `;` (advancing `i` over the
/// consumed groups) or `:` subparameter form. Returns an un-quantized color.
fn ext_color(groups: &[&[u16]], i: &mut usize) -> Option<Color> {
    let g = groups[*i];
    if g.len() >= 2 {
        return parse_ext(&g[1..]);
    }
    match groups.get(*i + 1).and_then(|p| p.first().copied())? {
        5 => {
            let idx = groups.get(*i + 2).and_then(|p| p.first().copied())?;
            *i += 2;
            Some(Color::Indexed(idx as u8))
        }
        2 => {
            let r = groups.get(*i + 2).and_then(|p| p.first().copied())?;
            let g = groups.get(*i + 3).and_then(|p| p.first().copied())?;
            let b = groups.get(*i + 4).and_then(|p| p.first().copied())?;
            *i += 4;
            Some(Color::Rgb(r as u8, g as u8, b as u8))
        }
        _ => None,
    }
}

/// Parse the subparameter form of an extended color, e.g. `[5, n]` (256) or
/// `[2, r, g, b]` (with an optional leading colorspace id). Un-quantized.
fn parse_ext(sub: &[u16]) -> Option<Color> {
    match sub.first().copied()? {
        5 => sub.get(1).map(|n| Color::Indexed(*n as u8)),
        2 => {
            let vals = &sub[1..];
            let (r, g, b) = match vals.len() {
                3 => (vals[0], vals[1], vals[2]),
                n if n >= 4 => (vals[n - 3], vals[n - 2], vals[n - 1]),
                _ => return None,
            };
            Some(Color::Rgb(r as u8, g as u8, b as u8))
        }
        _ => None,
    }
}

fn row_to_line(cells: Vec<GridCell>, base: Style) -> RenderedLine {
    let mut end = cells.len();
    while end > 0 && matches!(cells[end - 1], GridCell::Blank(s) if s == base) {
        end -= 1;
    }
    let cells = &cells[..end];
    if cells.is_empty() {
        return RenderedLine {
            line: Line::default(),
            plain: String::new(),
        };
    }

    let mut plain = String::new();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut current_style: Option<Style> = None;

    for cell in cells {
        let (piece, cell_style) = match cell {
            GridCell::Blank(s) => (" ", *s),
            GridCell::Grapheme { text, style, .. } => (text.as_str(), *style),
            GridCell::WideSpacer(_) => continue,
        };
        plain.push_str(piece);
        match current_style {
            Some(s) if s != cell_style => {
                spans.push(Span::styled(std::mem::take(&mut buf), s));
                current_style = Some(cell_style);
            }
            None => {
                current_style = Some(cell_style);
            }
            _ => {}
        }
        buf.push_str(piece);
    }

    if let Some(s) = current_style
        && !buf.is_empty()
    {
        spans.push(Span::styled(buf, s));
    }

    RenderedLine {
        line: Line::from(spans),
        plain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(raw: &str) -> String {
        render_terminal_plain(raw)
    }

    fn lines(raw: &str) -> Vec<String> {
        render_terminal_lines(raw, Style::default())
            .into_iter()
            .map(|rl| rl.plain)
            .collect()
    }

    #[test]
    fn strips_sgr_to_plain_text() {
        assert_eq!(plain("\x1b[1m\x1b[36mbazel\x1b[0m"), "bazel");
    }

    #[test]
    fn carriage_return_overwrites_in_place() {
        assert_eq!(plain("aaaa\rbb"), "bbaa");
    }

    #[test]
    fn progress_bar_collapses_to_final_state() {
        assert_eq!(plain("10%\r50%\r100%\n"), "100%");
    }

    #[test]
    fn newline_splits_lines() {
        assert_eq!(lines("a\nb"), vec!["a", "b"]);
    }

    #[test]
    fn trailing_newline_adds_no_blank_line() {
        assert_eq!(lines("a\n"), vec!["a"]);
        assert_eq!(lines("a\n\n"), vec!["a", ""]);
    }

    #[test]
    fn cursor_up_then_carriage_return_and_erase() {
        // Write two lines, move up, overwrite the start, erase to end of line.
        assert_eq!(lines("line1\nline2\x1b[A\rXX\x1b[K"), vec!["XX", "line2"]);
    }

    #[test]
    fn tab_advances_to_next_stop() {
        assert_eq!(plain("a\tb"), "a       b");
    }

    #[test]
    fn malformed_escape_does_not_panic() {
        assert_eq!(plain("\x1b[38;5mhi"), "hi");
        assert!(plain("\x1b[99999999999m\x1b[mok").contains("ok"));
    }

    #[test]
    fn sgr_splits_into_styled_spans() {
        let rendered = render_terminal_lines("plain \x1b[31mred\x1b[0m", Style::default());
        assert_eq!(rendered.len(), 1);
        let spans = &rendered[0].line.spans;
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].content.as_ref(), "plain ");
        assert_eq!(spans[1].content.as_ref(), "red");
        assert!(spans[1].style.fg.is_some());
        assert_eq!(rendered[0].plain, "plain red");
    }

    #[test]
    fn idempotent_line_count() {
        let raw = "a\nb\x1b[32mc\x1b[0m\rd\ne";
        let first = render_terminal_lines(raw, Style::default()).len();
        let second = render_terminal_lines(raw, Style::default()).len();
        assert_eq!(first, second);
    }

    #[test]
    fn empty_input_yields_no_lines() {
        assert!(render_terminal_lines("", Style::default()).is_empty());
    }

    #[test]
    fn ansi16_mapping() {
        assert_eq!(ansi16(1), Color::Red);
        assert_eq!(ansi16(6), Color::Cyan);
        assert_eq!(ansi16_bright(2), Color::LightGreen);
        assert_eq!(ansi16_bright(7), Color::White);
    }

    #[test]
    fn ext_color_subparam_forms() {
        assert_eq!(parse_ext(&[5, 42]), Some(Color::Indexed(42)));
        assert_eq!(parse_ext(&[2, 10, 20, 30]), Some(Color::Rgb(10, 20, 30)));
        assert_eq!(parse_ext(&[2, 0, 10, 20, 30]), Some(Color::Rgb(10, 20, 30)));
        assert_eq!(parse_ext(&[2, 1]), None);
    }

    #[test]
    fn windows_crlf_line_endings() {
        assert_eq!(lines("a\r\nb\r\nc\r\n"), vec!["a", "b", "c"]);
    }

    #[test]
    fn ignores_dec_private_modes_and_osc() {
        let raw = "\x1b[?25l\x1b]0;window title\x07hello\x1b[?1049h world\x1b[?25h";
        assert_eq!(plain(raw), "hello world");
    }

    #[test]
    fn ignores_cursor_save_restore_and_absolute_positioning() {
        assert_eq!(plain("\x1b7\x1b[10;5Hkept\x1b8"), "kept");
    }

    #[test]
    fn forced_sgr_over_crlf_renders_styled() {
        let rendered =
            render_terminal_lines("\x1b[01;31mmatch\x1b[0m\r\nplain\r\n", Style::default());
        assert_eq!(rendered.len(), 2);
        assert_eq!(rendered[0].plain, "match");
        assert_eq!(rendered[1].plain, "plain");
        assert!(rendered[0].line.spans.iter().any(|s| s.style.fg.is_some()));
    }

    #[test]
    fn git_bash_gnu_grep_color() {
        let rendered =
            render_terminal_lines("\x1b[01;31m\x1b[Kfoo\x1b[m\x1b[Kbar\n", Style::default());
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].plain, "foobar");
        let spans = &rendered[0].line.spans;
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].content.as_ref(), "foo");
        assert!(spans[0].style.fg.is_some());
        assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(spans[1].content.as_ref(), "bar");
        assert_eq!(spans[1].style, Style::default());
    }

    #[test]
    fn powershell_truecolor_psstyle() {
        let rendered = render_terminal_lines(
            "\x1b[38;2;255;128;0mWARNING\x1b[0m: low disk\n",
            Style::default(),
        );
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].plain, "WARNING: low disk");
        let spans = &rendered[0].line.spans;
        assert_eq!(spans[0].content.as_ref(), "WARNING");
        assert!(spans[0].style.fg.is_some());
        assert_eq!(spans[1].style, Style::default());
    }

    #[test]
    fn progress_erase_entire_line_collapses() {
        assert_eq!(lines("loading 99%\x1b[2K\rdone\n"), vec!["done"]);
    }

    // ── Grapheme cell-grid alignment tests ──────────────────────────

    #[test]
    fn cjk_and_emoji_carriage_return_overwrite_aligns_by_display_columns() {
        // "中文" occupies 4 display columns (0..2 = "中", 2..4 = "文").
        // Overwriting 4 narrow ASCII chars after `\r` replaces the full 4 columns.
        assert_eq!(plain("中文\rABCD"), "ABCD");
        // Overwriting 2 narrow ASCII chars replaces only "中" (cols 0..2), preserving "文".
        assert_eq!(plain("中文\rAB"), "AB文");
        // Overwriting 4 narrow ASCII chars with one 2-col CJK char replaces cols 0..2.
        assert_eq!(plain("ABCD\r中"), "中CD");
    }

    #[test]
    fn half_cell_overwrite_blanks_orphaned_wide_partner() {
        // Overwriting col 0 of "中文" with 1-col 'A' splits "中" -> col 0='A', col 1=' ', cols 2..4="文".
        let out_left = plain("中文\rA");
        assert_eq!(out_left, "A 文");
        assert_eq!(out_left.width(), 4);

        // Moving to col 1 (right half of "中") and writing 'X' blanks col 0 -> " X文".
        let out_right = plain("中文\r\x1b[CX");
        assert_eq!(out_right, " X文");
        assert_eq!(out_right.width(), 4);

        // Writing a 2-col char across cols 1..3 of "中文" splits BOTH "中" (col 0) and "文" (col 3);
        // trailing default-style blank at col 3 is trimmed by row_to_line.
        let out_straddle = plain("中文\r\x1b[C好");
        assert_eq!(out_straddle, " 好");
    }

    #[test]
    fn half_cell_straddle_preserves_trailing_text_columns() {
        // "中文!" occupies cols 0..2="中", 2..4="文", 4="!".
        // Writing 2-col "好" at cols 1..3 blanks col 0 and col 3, leaving '!' at col 4.
        let out = plain("中文!\r\x1b[C好");
        assert_eq!(out, " 好 !");
        assert_eq!(out.width(), 5);
    }

    #[test]
    fn csi_erase_line_modes_sanitize_split_wide_graphemes() {
        // CSI 0 K at col 1 (inside "中") blanks col 0 and erases from col 1 onward.
        assert_eq!(plain("中文\r\x1b[C\x1b[K"), "");
        // CSI 0 K at col 3 (inside "文") keeps "中" (cols 0..2) and blanks col 2.
        assert_eq!(plain("中文\r\x1b[3C\x1b[K"), "中");
        // CSI 1 K at col 0 (left half of "中") erases col 0 and blanks orphaned spacer at col 1,
        // keeping "文" anchored at col 2.
        let mode1_left = plain("中文\r\x1b[1K");
        assert_eq!(mode1_left, "  文");
        assert_eq!(mode1_left.width(), 4);
        // CSI 1 K at col 2 (left half of "文") erases cols 0..=2 and blanks col 3.
        assert_eq!(plain("中文\r\x1b[2C\x1b[1K"), "");
    }

    #[test]
    fn merges_combining_marks_vs16_zwj_and_flags_into_single_grapheme_cells() {
        // Decomposed `e\u{0301}` merges into 1 cell at col 0; `\x08X` overwrites col 0.
        assert_eq!(plain("e\u{0301}\x08X"), "X");
        assert_eq!(plain("e\u{0301}b\r12"), "12");

        // `⚠️` (U+26A0 + U+FE0F) upgrades cell width 1 -> 2, so following '!' lands at col 2,
        // and `\rAB` overwrites the full 2-column `⚠️` cell leaving "AB!".
        let vs16 = plain("\u{26a0}\u{fe0f}!\rAB");
        assert_eq!(vs16, "AB!");
        assert_eq!(vs16.width(), 3);

        // ZWJ family `👨‍👩‍👧‍👦` merges all 7 code points into one 2-column cell (cols 0..2).
        let zwj = plain("👨‍👩‍👧‍👦!\rAB");
        assert_eq!(zwj, "AB!");

        // Regional indicator flag pair `🇨🇳` + `🇺🇸` forms two distinct 2-column cells (cols 0..2, 2..4).
        let flags = plain("🇨🇳🇺🇸\rAB");
        assert_eq!(flags, "AB🇺🇸");
        assert_eq!(flags.width(), 4);
    }

    #[test]
    fn tab_after_wide_cjk_advances_from_true_display_column() {
        // "中文" advances cursor to col 4 (not 2!), so `\t` advances 4 cols to stop 8.
        let out = plain("中文\tX");
        assert_eq!(out, "中文    X");
        assert_eq!(out.width(), 9);
    }
}
