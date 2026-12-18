use std::fmt;

use anstyle_parse::{DefaultCharAccumulator, Params, Parser, Perform};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

/// Represents a line segment (physical row) with its content and ANSI state
#[derive(Debug, Clone)]
pub struct LineSegment<'a> {
    /// Contiguous string content
    pub content: &'a str,
    /// Has a trailing crlf at the end of it
    pub ends_with_crlf: bool,
}

impl fmt::Display for LineSegment<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // To write without crlf, can simply write segment.content
        write!(f, "{}", self.content)?;
        if self.ends_with_crlf {
            write!(f, "\r\n")?;
        }
        Ok(())
    }
}

/// The parse events `split_into_line_segments` distinguishes. Printable
/// characters are grouped into Unicode extended grapheme clusters for display
/// width measurement; zero-width SGR sequences remain transparent to adjacent
/// grapheme continuation (e.g. `e\x1b[31m\u{0301}`), while CR, LF, and other
/// control/escape actions delimit grapheme runs and extend byte slices.
enum SegmentEvent {
    Print(char),
    CarriageReturn,
    LineFeed,
    /// Zero-width SGR sequence (`CSI ... m`), transparent to grapheme clustering.
    Sgr,
    /// Any other complete escape/control action.
    Other,
}

/// `anstyle_parse::Perform` implementor that records the single event (if
/// any) produced by the byte just fed to the parser.
///
/// The VTE state machine dispatches at most one action per input byte, so a
/// one-slot buffer is sufficient. Print events are dispatched on the *final*
/// byte of a UTF-8 sequence; the char itself tells us how many bytes it spans.
#[derive(Default)]
struct EventCollector {
    event: Option<SegmentEvent>,
}

impl Perform for EventCollector {
    fn print(&mut self, c: char) {
        self.event = Some(SegmentEvent::Print(c));
    }

    fn execute(&mut self, byte: u8) {
        self.event = Some(match byte {
            b'\r' => SegmentEvent::CarriageReturn,
            b'\n' => SegmentEvent::LineFeed,
            _ => SegmentEvent::Other,
        });
    }

    fn csi_dispatch(&mut self, _: &Params, intermediates: &[u8], ignore: bool, action: u8) {
        self.event = Some(if !ignore && intermediates.is_empty() && action == b'm' {
            SegmentEvent::Sgr
        } else {
            SegmentEvent::Other
        });
    }

    fn esc_dispatch(&mut self, _: &[u8], _: bool, _: u8) {
        self.event = Some(SegmentEvent::Other);
    }

    fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {
        self.event = Some(SegmentEvent::Other);
    }

    fn hook(&mut self, _: &Params, _: &[u8], _: bool, _: u8) {
        self.event = Some(SegmentEvent::Other);
    }

    fn put(&mut self, _: u8) {
        self.event = Some(SegmentEvent::Other);
    }

    fn unhook(&mut self) {
        self.event = Some(SegmentEvent::Other);
    }
}

/// Byte mapping for a single `Print(char)` within a contiguous grapheme run.
struct PrintedChar {
    /// Byte offset of this char inside `run_plain`.
    plain_offset: usize,
    /// Byte start of this char in the original `input`.
    input_start: usize,
    /// Byte end of this char in the original `input`.
    char_end: usize,
    /// Byte end in `input` including any immediately following inline SGR escapes.
    extent_end: usize,
}

#[allow(clippy::too_many_arguments)]
fn flush_grapheme_run<'a>(
    input: &'a str,
    term_width: usize,
    run_plain: &mut String,
    run_chars: &mut Vec<PrintedChar>,
    segments: &mut Vec<LineSegment<'a>>,
    segment_start: &mut usize,
    segment_end: &mut usize,
    visual_width: &mut usize,
    has_visual: &mut bool,
) {
    if run_plain.is_empty() {
        return;
    }

    let mut ci = 0_usize;
    for (g_plain_start, grapheme) in run_plain.grapheme_indices(true) {
        let g_plain_end = g_plain_start + grapheme.len();
        debug_assert_eq!(run_chars[ci].plain_offset, g_plain_start);
        let first_ci = ci;
        while ci + 1 < run_chars.len() && run_chars[ci + 1].plain_offset < g_plain_end {
            ci += 1;
        }
        let last_ci = ci;
        ci += 1;

        let g_input_start = run_chars[first_ci].input_start;
        let g_char_end = run_chars[last_ci].char_end;
        let g_extent_end = run_chars[last_ci].extent_end;

        // Fold any unclaimed bytes preceding this grapheme into the segment
        // ending right at the grapheme boundary.
        *segment_end = g_input_start;

        let g_width = grapheme.width();
        let new_width = *visual_width + g_width;
        if new_width > term_width && *has_visual {
            segments.push(LineSegment {
                content: &input[*segment_start..*segment_end],
                ends_with_crlf: false,
            });
            *segment_start = *segment_end;

            if g_width > term_width {
                // Single grapheme wider than viewport: keep the cluster intact
                // in its own segment and leave any trailing SGR for the next slice.
                segments.push(LineSegment {
                    content: &input[*segment_start..g_char_end],
                    ends_with_crlf: false,
                });
                *segment_start = g_char_end;
                *segment_end = g_extent_end;
                *visual_width = 0;
                *has_visual = false;
            } else {
                *segment_end = g_extent_end;
                *visual_width = g_width;
                *has_visual = true;
            }
        } else {
            *segment_end = g_extent_end;
            *visual_width = new_width;
            *has_visual = true;
        }
    }

    run_plain.clear();
    run_chars.clear();
}

/// Main function for splitting text into line segments with zero-copy slices
/// aligned on extended Unicode grapheme cluster display widths.
pub fn split_into_line_segments<'a>(input: &'a str, term_width: usize) -> Vec<LineSegment<'a>> {
    let mut parser = Parser::<DefaultCharAccumulator>::new();
    let mut performer = EventCollector::default();

    let mut segments = Vec::<LineSegment>::new();
    let mut segment_start = 0_usize;
    let mut segment_end = 0_usize;
    let mut visual_width = 0_usize;
    let mut has_visual = false;
    let mut prev_is_cr = false;

    let mut run_plain = String::new();
    let mut run_chars = Vec::<PrintedChar>::new();

    for (index, byte) in input.bytes().enumerate() {
        parser.advance(&mut performer, byte);
        let Some(event) = performer.event.take() else {
            // Mid-sequence byte (escape params, UTF-8 continuation, …): the
            // action it belongs to is dispatched on the sequence's final byte
            // and its bytes are claimed then.
            continue;
        };

        let mut is_cr = false;

        match event {
            SegmentEvent::LineFeed => {
                flush_grapheme_run(
                    input,
                    term_width,
                    &mut run_plain,
                    &mut run_chars,
                    &mut segments,
                    &mut segment_start,
                    &mut segment_end,
                    &mut visual_width,
                    &mut has_visual,
                );
                // Emit current segment but strip \r if the segment ended with it.
                // Note: `segment_end` (not `index`) is deliberate — a LF can
                // fire mid-escape-sequence ("\x1b[3\n1m"), and the pending
                // escape bytes must not leak into the emitted segment.
                segments.push(LineSegment {
                    content: &input[segment_start..segment_end - usize::from(prev_is_cr)],
                    ends_with_crlf: true,
                });
                visual_width = 0;
                has_visual = false;
                segment_end = index + 1;
                segment_start = segment_end;
            }
            SegmentEvent::CarriageReturn => {
                flush_grapheme_run(
                    input,
                    term_width,
                    &mut run_plain,
                    &mut run_chars,
                    &mut segments,
                    &mut segment_start,
                    &mut segment_end,
                    &mut visual_width,
                    &mut has_visual,
                );
                // Reset visual width and continue with the current segment
                segment_end = index + 1;
                visual_width = 0;
                is_cr = true;
            }
            SegmentEvent::Print(ch) => {
                let char_bytes = ch.len_utf8();
                let char_start = index + 1 - char_bytes;
                let char_end = index + 1;
                let plain_offset = run_plain.len();
                run_plain.push(ch);
                run_chars.push(PrintedChar {
                    plain_offset,
                    input_start: char_start,
                    char_end,
                    extent_end: char_end,
                });
            }
            SegmentEvent::Sgr => {
                if let Some(last) = run_chars.last_mut() {
                    last.extent_end = index + 1;
                } else {
                    segment_end = index + 1;
                }
            }
            SegmentEvent::Other => {
                flush_grapheme_run(
                    input,
                    term_width,
                    &mut run_plain,
                    &mut run_chars,
                    &mut segments,
                    &mut segment_start,
                    &mut segment_end,
                    &mut visual_width,
                    &mut has_visual,
                );
                segment_end = index + 1;
            }
        }

        prev_is_cr = is_cr;
    }

    flush_grapheme_run(
        input,
        term_width,
        &mut run_plain,
        &mut run_chars,
        &mut segments,
        &mut segment_start,
        &mut segment_end,
        &mut visual_width,
        &mut has_visual,
    );

    // Trailing bytes that never completed an action (e.g. a dangling "\x1b[")
    // are left out of `segment_end`.
    if segment_end > segment_start {
        let input_start = input.as_ptr();
        if let Some(last) = segments.last_mut() {
            let last_start = last.content.as_ptr();
            let last_end = unsafe { last_start.add(last.content.len()) };
            if !last.ends_with_crlf && !has_visual {
                debug_assert_eq!(segment_start, (last_end as usize - input_start as usize));
                let last_offset = last_start as usize - input_start as usize;
                last.content = &input[last_offset..segment_end];
            } else {
                segments.push(LineSegment {
                    content: &input[segment_start..segment_end],
                    ends_with_crlf: false,
                });
            }
        } else {
            segments.push(LineSegment {
                content: &input[segment_start..segment_end],
                ends_with_crlf: false,
            });
        }
    }

    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_string() {
        let segments = split_into_line_segments("", 10);
        assert_eq!(segments.len(), 0);
    }

    #[test]
    fn test_simple_text() {
        let input = "hello";
        let segments = split_into_line_segments(input, 10);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].content, "hello");
        assert!(!segments[0].ends_with_crlf);
    }

    #[test]
    fn test_text_wrapping() {
        let input = "hello world";
        let segments = split_into_line_segments(input, 8);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].content, "hello wo");
        assert!(!segments[0].ends_with_crlf);
        assert_eq!(segments[1].content, "rld");
        assert!(!segments[1].ends_with_crlf);
    }

    #[test]
    fn test_newline_handling() {
        let input = "line1\nline2";
        let segments = split_into_line_segments(input, 20);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].content, "line1");
        assert!(segments[0].ends_with_crlf);
        assert_eq!(segments[1].content, "line2");
        assert!(!segments[1].ends_with_crlf);
    }

    #[test]
    fn test_crlf_handling() {
        let input = "line1\r\nline2\nline3";
        let segments = split_into_line_segments(input, 20);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].content, "line1");
        assert!(segments[0].ends_with_crlf);
        assert_eq!(segments[1].content, "line2");
        assert!(segments[1].ends_with_crlf);
        assert_eq!(segments[2].content, "line3");
        assert!(!segments[2].ends_with_crlf);
    }

    #[test]
    fn test_bare_cr_resets_width() {
        let input = "12345\r67";
        let segments = split_into_line_segments(input, 10);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].content, "12345\r67");
        assert!(!segments[0].ends_with_crlf);
    }

    #[test]
    fn test_edge_case_char_wider_than_terminal() {
        let input = "😊";
        let segments = split_into_line_segments(input, 1);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].content, "😊");

        // Multi-scalar wide grapheme in a 1-column terminal stays intact per segment.
        let multi = "a⚠️b";
        let segs = split_into_line_segments(multi, 1);
        let views: Vec<&str> = segs.iter().map(|s| s.content).collect();
        assert_eq!(views, vec!["a", "⚠️", "b"]);
    }

    #[test]
    fn test_zero_width_segment_merging() {
        let input = "line1\x1b[31m";
        let segments = split_into_line_segments(input, 20);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].content, "line1\x1b[31m");
        assert!(!segments[0].ends_with_crlf);

        let input2 = "line1\n\x1b[31m";
        let segments2 = split_into_line_segments(input2, 20);
        assert_eq!(segments2.len(), 2);
        assert_eq!(segments2[0].content, "line1");
        assert!(segments2[0].ends_with_crlf);
        assert_eq!(segments2[1].content, "\x1b[31m");
        assert!(!segments2[1].ends_with_crlf);
    }

    #[test]
    fn test_multiple_ansi_codes() {
        let input = "\x1b[1m\x1b[31mBold Red\x1b[0m";
        let segments = split_into_line_segments(input, 20);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].content, input);
    }

    #[test]
    fn test_wrap_at_exact_width() {
        let input = "12345678";
        let segments = split_into_line_segments(input, 8);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].content, "12345678");
    }

    #[test]
    fn test_wrap_with_trailing_ansi() {
        let input = "12345678\x1b[0m90";
        let segments = split_into_line_segments(input, 8);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].content, "12345678\x1b[0m");
        assert_eq!(segments[1].content, "90");
    }

    #[test]
    fn test_cr_before_lf() {
        let input = "test\r\n";
        let segments = split_into_line_segments(input, 10);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].content, "test");
        assert!(segments[0].ends_with_crlf);
    }

    #[test]
    fn test_multiple_segments_with_ansi() {
        let input = "\x1b[32mline1\nline2\nline3\x1b[0m";
        let segments = split_into_line_segments(input, 20);
        assert_eq!(segments.len(), 3);

        assert!(segments[0].content.starts_with("\x1b[32m"));
        assert!(segments[0].ends_with_crlf);

        assert_eq!(segments[1].content, "line2");
        assert!(segments[1].ends_with_crlf);

        assert!(segments[2].content.ends_with("\x1b[0m"));
        assert!(!segments[2].ends_with_crlf);
    }

    #[test]
    fn test_visual_width_calculation_with_unicode() {
        let input = "hello 你好";
        let segments = split_into_line_segments(input, 10);
        assert_eq!(segments.len(), 1);

        let segments2 = split_into_line_segments(input, 9);
        assert_eq!(segments2.len(), 2);
    }

    #[test]
    fn test_vs16_zwj_flag_skin_tone_and_combining_grapheme_widths() {
        // VS16 warning sign `⚠️` (U+26A0 U+FE0F) has cluster width 2, not scalar 1+0=1.
        // At width 3, "ab⚠️" (1+1+2 = 4 > 3) wraps before `⚠️` without splitting U+FE0F.
        let vs16 = "ab\u{26a0}\u{fe0f}c";
        let segs: Vec<&str> = split_into_line_segments(vs16, 3)
            .into_iter()
            .map(|s| s.content)
            .collect();
        assert_eq!(segs, vec!["ab", "\u{26a0}\u{fe0f}c"]);

        // ZWJ family emoji `👨‍👩‍👧‍👦` has cluster width 2 (not 8) and never splits mid-ZWJ.
        let zwj = "a👨‍👩‍👧‍👦b";
        let segs_fit: Vec<&str> = split_into_line_segments(zwj, 4)
            .into_iter()
            .map(|s| s.content)
            .collect();
        assert_eq!(segs_fit, vec!["a👨‍👩‍👧‍👦b"]);
        let segs_wrap: Vec<&str> = split_into_line_segments(zwj, 2)
            .into_iter()
            .map(|s| s.content)
            .collect();
        assert_eq!(segs_wrap, vec!["a", "👨‍👩‍👧‍👦", "b"]);

        // Regional indicator flag `🇨🇳` (U+1F1E8 U+1F1F3) has cluster width 2 and stays paired.
        let flag = "ab🇨🇳cd";
        let segs_flag: Vec<&str> = split_into_line_segments(flag, 3)
            .into_iter()
            .map(|s| s.content)
            .collect();
        assert_eq!(segs_flag, vec!["ab", "🇨🇳c", "d"]);

        // Skin-tone modifier `👍🏽` (U+1F44D U+1F3FD) stays intact as width 2.
        let skin = "x👍🏽y";
        let segs_skin: Vec<&str> = split_into_line_segments(skin, 2)
            .into_iter()
            .map(|s| s.content)
            .collect();
        assert_eq!(segs_skin, vec!["x", "👍🏽", "y"]);

        // Decomposed combining mark `e\u{0301}` stays attached to base `e` as width 1.
        let comb = "123e\u{0301}5";
        let segs_comb: Vec<&str> = split_into_line_segments(comb, 4)
            .into_iter()
            .map(|s| s.content)
            .collect();
        assert_eq!(segs_comb, vec!["123e\u{0301}", "5"]);
    }

    #[test]
    fn test_cross_sgr_combining_cluster_wraps_atomically() {
        // Base `e` and combining `\u{0301}` separated by inline SGR `\x1b[31m`.
        // At width 4 after "1234", the entire cluster `e\x1b[31m\u{0301}` wraps together.
        let input = "1234e\x1b[31m\u{0301}x\x1b[0m";
        let segs = split_into_line_segments(input, 4);
        let views: Vec<(&str, bool)> = segs
            .iter()
            .map(|s| (s.content, s.ends_with_crlf))
            .collect();
        assert_eq!(
            views,
            vec![("1234", false), ("e\x1b[31m\u{0301}x\x1b[0m", false)]
        );

        // When it fits on the current line ("123" + width 1 == 4), `\u{0301}` does not
        // spill onto the next line.
        let fits = "123e\x1b[31m\u{0301}5\x1b[0m";
        let segs_fit: Vec<&str> = split_into_line_segments(fits, 4)
            .into_iter()
            .map(|s| s.content)
            .collect();
        assert_eq!(segs_fit, vec!["123e\x1b[31m\u{0301}", "5\x1b[0m"]);
    }

    #[test]
    fn test_soft_wrapped_segments_carry_sgr_stream_without_spurious_reset() {
        // Soft-wrapped segments omit `\r\n` and emit the exact ANSI stream so the
        // terminal's active SGR state carries across wrapped physical rows until reset.
        // Display widths: 你(2)+好(2)=4 | ⚠️(2)+世(2)=4 | 界(2)=2.
        let input = "\x1b[1;31m你好⚠️世界\x1b[0m";
        let segs = split_into_line_segments(input, 4);
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0].content, "\x1b[1;31m你好");
        assert!(!segs[0].ends_with_crlf);
        assert_eq!(segs[1].content, "⚠️世");
        assert!(!segs[1].ends_with_crlf);
        assert_eq!(segs[2].content, "界\x1b[0m");
        assert!(!segs[2].ends_with_crlf);
    }
}
