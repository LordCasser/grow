//! Differential test: the anstyle-parse-based `split_into_line_segments`
//! against a `termwiz`-parsed reference splitter using extended Unicode
//! grapheme cluster widths.
//!
//! Production code uses `anstyle-parse` for ANSI line splitting. This test
//! embeds a `termwiz`-based reference splitter with the same extended grapheme
//! cluster width contract and asserts identical observable output so the two
//! parsers cannot drift. `termwiz` is a dev-dependency only (not linked into
//! shipped binaries).
//!
//! Inputs are restricted to what the production splitter actually sees:
//! complete escape sequences (the `termwiz` reference asserts on trailing
//! incomplete ones) and no raw C1 controls encoded as UTF-8.

use ratatui_inline::split_into_line_segments;

// ─── Reference: termwiz ANSI parser + extended grapheme cluster widths ──────

struct RefSegment<'a> {
    content: &'a str,
    ends_with_crlf: bool,
}

struct RefPrintedChar {
    plain_offset: usize,
    input_start: usize,
    char_end: usize,
    extent_end: usize,
}

#[allow(clippy::too_many_arguments)]
fn flush_ref_run<'a>(
    input: &'a str,
    term_width: usize,
    run_plain: &mut String,
    run_chars: &mut Vec<RefPrintedChar>,
    segments: &mut Vec<RefSegment<'a>>,
    segment_start: &mut usize,
    segment_end: &mut usize,
    visual_width: &mut usize,
    has_visual: &mut bool,
) {
    use unicode_segmentation::UnicodeSegmentation as _;
    use unicode_width::UnicodeWidthStr as _;

    if run_plain.is_empty() {
        return;
    }

    let mut ci = 0_usize;
    for (g_plain_start, grapheme) in run_plain.grapheme_indices(true) {
        let g_plain_end = g_plain_start + grapheme.len();
        assert_eq!(run_chars[ci].plain_offset, g_plain_start);
        let first_ci = ci;
        while ci + 1 < run_chars.len() && run_chars[ci + 1].plain_offset < g_plain_end {
            ci += 1;
        }
        let last_ci = ci;
        ci += 1;

        let g_input_start = run_chars[first_ci].input_start;
        let g_char_end = run_chars[last_ci].char_end;
        let g_extent_end = run_chars[last_ci].extent_end;

        *segment_end = g_input_start;

        let g_width = grapheme.width();
        let new_width = *visual_width + g_width;
        if new_width > term_width && *has_visual {
            segments.push(RefSegment {
                content: &input[*segment_start..*segment_end],
                ends_with_crlf: false,
            });
            *segment_start = *segment_end;

            if g_width > term_width {
                segments.push(RefSegment {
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

fn is_plain_sgr_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x1b[")
        && bytes.ends_with(b"m")
        && bytes[2..bytes.len() - 1]
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b';' | b':'))
}

fn reference_split<'a>(input: &'a str, term_width: usize) -> Vec<RefSegment<'a>> {
    use termwiz::escape::{Action, ControlCode, parser::Parser};

    let mut parser = Parser::new();
    let mut remaining_bytes = input.as_bytes();
    let mut byte_cursor = 0_usize;

    let mut segments = Vec::<RefSegment>::new();
    let mut segment_start = 0_usize;
    let mut segment_end = 0_usize;
    let mut visual_width = 0_usize;
    let mut has_visual = false;
    let mut prev_is_cr = false;

    let mut run_plain = String::new();
    let mut run_chars = Vec::<RefPrintedChar>::new();

    while let Some((ansi_action, consumed)) = parser.parse_first(remaining_bytes) {
        let action_start = byte_cursor;
        let action_end = byte_cursor + consumed;
        remaining_bytes = &remaining_bytes[consumed..];
        byte_cursor = action_end;
        let mut is_cr = false;

        match ansi_action {
            Action::Control(ControlCode::LineFeed) => {
                flush_ref_run(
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
                segments.push(RefSegment {
                    content: &input[segment_start..segment_end - usize::from(prev_is_cr)],
                    ends_with_crlf: true,
                });
                visual_width = 0;
                has_visual = false;
                segment_end = action_end;
                segment_start = segment_end;
            }
            Action::Control(ControlCode::CarriageReturn) => {
                flush_ref_run(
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
                segment_end = action_end;
                visual_width = 0;
                is_cr = true;
            }
            Action::Print(ch) => {
                let plain_offset = run_plain.len();
                run_plain.push(ch);
                run_chars.push(RefPrintedChar {
                    plain_offset,
                    input_start: action_start,
                    char_end: action_end,
                    extent_end: action_end,
                });
            }
            Action::PrintString(_) => unreachable!(),
            _ if is_plain_sgr_bytes(&input.as_bytes()[action_start..action_end]) => {
                if let Some(last) = run_chars.last_mut() {
                    last.extent_end = action_end;
                } else {
                    segment_end = action_end;
                }
            }
            _ => {
                flush_ref_run(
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
                segment_end = action_end;
            }
        }

        prev_is_cr = is_cr;
    }

    assert!(remaining_bytes.is_empty(), "{remaining_bytes:?}");

    flush_ref_run(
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

    if segment_end > segment_start {
        let input_start = input.as_ptr();
        if let Some(last) = segments.last_mut() {
            let last_start = last.content.as_ptr();
            let last_end = unsafe { last_start.add(last.content.len()) };
            if !last.ends_with_crlf && !has_visual {
                assert_eq!(segment_start, (last_end as usize - input_start as usize));
                let last_offset = last_start as usize - input_start as usize;
                last.content = &input[last_offset..];
            } else {
                segments.push(RefSegment {
                    content: &input[segment_start..segment_end],
                    ends_with_crlf: false,
                });
            }
        } else {
            segments.push(RefSegment {
                content: &input[segment_start..segment_end],
                ends_with_crlf: false,
            });
        }
    }

    segments
}

// ─── Comparison harness ─────────────────────────────────────────────────────

#[track_caller]
fn assert_same(input: &str, widths: &[usize]) {
    for &width in widths {
        let actual = split_into_line_segments(input, width);
        let expected = reference_split(input, width);
        let actual_view: Vec<(&str, bool)> = actual
            .iter()
            .map(|s| (s.content, s.ends_with_crlf))
            .collect();
        let expected_view: Vec<(&str, bool)> = expected
            .iter()
            .map(|s| (s.content, s.ends_with_crlf))
            .collect();
        assert_eq!(
            actual_view, expected_view,
            "divergence for width {width}, input: {input:?}"
        );
    }
}

const WIDTHS: &[usize] = &[1, 2, 3, 5, 8, 10, 20, 80, 200];

#[test]
fn corpus_matches_reference() {
    let corpus: &[&str] = &[
        "",
        "hello",
        "hello world, this is a longer line that will wrap several times",
        "line1\nline2\nline3",
        "line1\r\nline2\r\n",
        "12345\r67",
        "\r\r\n\n\r",
        "😊😊😊 emoji wall 😊😊😊",
        "hello 你好 混合 width",
        "\x1b[31mred\x1b[0m plain \x1b[1;32;44mstyled\x1b[m",
        "\x1b[31m\x1b[1m\x1b[4mnested styles no text\x1b[0m",
        "12345678\x1b[0m90",
        "text\x1b]8;;https://example.com\x07link\x1b]8;;\x07 after",
        "osc title\x1b]0;window title\x07body",
        "cursor \x1b[2Amoves \x1b[10;20H everywhere",
        "tab\tand\x08backspace and \x07bell",
        "\x1b[38;5;196mext colors\x1b[38;2;10;20;30m truecolor\x1b[0m",
        "interrupted \x1b[3\nmid-sequence",
        "\x1b[31m\nstyle then newline",
        "trailing style 12345678\x1b[0m",
        "\x1b(Bcharset\x1b)0 escapes",
        "zero\u{200b}width\u{fe0f}chars",
        "combining a\u{0301}e\u{0301} accents",
        "vs16 ⚠️ warning ✅ check",
        "zwj 👨‍👩‍👧‍👦 family 👩🏽‍💻 coder",
        "flags 🇨🇳🇺🇸🇯🇵 sequence",
        "cross-sgr e\x1b[31m\u{0301} and \u{26a0}\x1b[33m\u{fe0f}\x1b[0m end",
    ];
    for input in corpus {
        assert_same(input, WIDTHS);
    }
}

/// Deterministic pseudo-random ANSI soup (xorshift, no extra deps).
#[test]
fn randomized_ansi_soup_matches_reference() {
    let mut state = 0x243F_6A88_85A3_08D3_u64; // seed: pi digits

    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    const PIECES: &[&str] = &[
        "word",
        "a",
        "longer-token",
        " ",
        "  ",
        "\n",
        "\r",
        "\r\n",
        "😊",
        "⚠️",
        "👨‍👩‍👧‍👦",
        "🇨🇳",
        "👍🏽",
        "你好",
        "é",
        "\u{0301}",
        "\u{fe0f}",
        "\u{200b}",
        "\x1b[31m",
        "\x1b[0m",
        "\x1b[1;44;38;5;10m",
        "\x1b[2K",
        "\x1b[10D",
        "\x1b]0;title\x07",
        "\x1b]8;;http://x\x07",
        "\t",
        "\x07",
    ];

    for _ in 0..2000 {
        let mut input = String::new();
        let len = (next() % 30) as usize;
        for _ in 0..len {
            input.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
        }
        let width = 1 + (next() % 40) as usize;
        assert_same(&input, &[width]);
    }
}
