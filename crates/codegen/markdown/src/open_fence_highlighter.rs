//! Streaming-render syntect caches for fenced code blocks in the unfrozen
//! tail. Two complementary strategies behind one entry point
//! ([`OpenFenceHighlighter::highlight_block`]):
//!
//! - **Still-open trailing block** (closing ``` not arrived): persists
//!   syntect's *resumable* per-line state ([`ParseState`]/[`HighlightState`]),
//!   immutable [`HighlightedLine`]s, and theme-adapted [`CachedRenderedCodeLine`]
//!   entries (pre-built `Line<'static>` + pre-scanned plain URLs) across
//!   `rerender_tail` calls so each committed line is highlighted, style-adapted,
//!   and URL-scanned once.
//! - **Closed blocks trapped in the tail** (e.g. inside an open list, which
//!   can never checkpoint): memoizes the batch highlight per
//!   `(fence_info, body)` behind `Arc<[Arc<HighlightedLine>]>` so cache hits
//!   are O(1) atomic refcount increments.
//!
//! Both paths are byte-identical to a one-shot batch render. Invalidation is
//! wholesale: the streaming renderer drops this struct on any
//! theme/style/width reset.
//!
//! # Invariants relied upon (open-block path)
//!
//! - **Append-only:** while a block is open the source only grows by appending,
//!   and (because nothing freezes) the block's start offset within the tail is
//!   stable. Both are guarded defensively here via contiguous `starts_with`
//!   prefix verification; on any mismatch the persisted state is discarded and
//!   rebuilt from scratch.
//! - **One `Event::Text` per pass:** `TextMergeWithOffset` coalesces the block
//!   body into a single `Event::Text`, so this is invoked once per block per
//!   render pass and only needs to persist *across* passes.

use std::collections::HashMap;
use std::sync::Arc;

use anstyle::Style as AnsiStyle;
use ratatui::text::Line;
use syntect::highlighting::{HighlightIterator, HighlightState, Highlighter};
use syntect::parsing::{ParseState, ScopeStack};
use syntect::util::LinesWithEndings;

use crate::colors::CodeRenderThemeKey;
use crate::render::render_highlighted_code_line;
use crate::syntax::{HighlightedLine, HighlightedLines, Syntect, syntax_highlight_raw};
use crate::url_scan::{PrecomputedPlainUrl, scan_line_plain_urls};

/// Byte budget for memoized closed-fence bodies; cleared wholesale on
/// overflow. Sized in body bytes (not entries) because pulldown can split a
/// list-indented fence into per-line `Event::Text` fragments — an entry
/// count would overflow on one large fence. If live bodies ever exceed the
/// budget the memo degrades to recomputing each pass (the pre-memo batch
/// behavior), never to unbounded memory or wrong output.
const CLOSED_MEMO_CAP_BYTES: usize = 256 * 1024;

/// Theme-adapted `Line<'static>` and pre-scanned plain URLs for a single
/// committed code line.
#[derive(Debug, Clone)]
pub(crate) struct CachedRenderedCodeLine {
    pub(crate) line: Line<'static>,
    pub(crate) plain_urls: Box<[PrecomputedPlainUrl]>,
}

/// Output of [`OpenFenceHighlighter::highlight_block`], carrying both the
/// highlighted line slice and optional incremental open-fence metadata so
/// `ParsedMarkdown::render_ratatui_streaming` and `StreamingMarkdownRenderer`
/// can splice only newly arrived lines in O(Δlines).
pub(crate) struct OpenFenceBlockHighlight {
    pub(crate) highlighted: HighlightedLines,
    pub(crate) skipped_committed_lines: usize,
    pub(crate) open_fence_committed_lines: Option<usize>,
    pub(crate) pre_rendered_committed: Vec<CachedRenderedCodeLine>,
}

/// Streaming syntect caches for fenced code blocks in the unfrozen tail:
/// incremental state for the single still-open trailing block, plus a memo
/// for closed blocks the tail re-parses every pass (see module docs).
///
/// Owns all the low-level syntect state so the parser/renderer don't have to.
pub(crate) struct OpenFenceHighlighter {
    /// Language/info token of the block currently cached. A change means a
    /// different syntax (and colors), so the cache must be rebuilt.
    fence_info: String,
    /// Block start offset within the tail. A change means we are looking at a
    /// different block, so the cache must be rebuilt.
    start_in_tail: usize,
    /// Contiguous committed source text up to and including the last `\n`,
    /// enabling O(N) vectorized `starts_with` prefix checks without walking
    /// nested segment vectors.
    committed_source: String,
    /// Highlighted, newline-terminated lines (one immutable `Arc` per committed line).
    committed_lines: Vec<Arc<HighlightedLine>>,
    /// Theme key under which `rendered_committed` was computed.
    rendered_theme: Option<CodeRenderThemeKey>,
    /// Theme-adapted `Line<'static>` + plain-URL matches parallel to `committed_lines`.
    rendered_committed: Vec<CachedRenderedCodeLine>,
    /// One-shot hint `(expected_start_in_tail, already_emitted_committed_lines)`
    /// supplied by `StreamingMarkdownRenderer` when `self.output.lines` already
    /// retains the prefix of this open fence.
    skip_committed_hint: Option<(usize, usize)>,
    /// syntect parse state AFTER the last committed (newline-terminated) line.
    parse_state: ParseState,
    /// syntect highlight state AFTER the last committed line.
    highlight_state: HighlightState,
    /// Memo for **closed** fences still in the unfrozen tail
    /// (`fence_info -> body -> Arc<[Arc<HighlightedLine>]>`).
    closed_memo: HashMap<String, HashMap<String, Arc<[Arc<HighlightedLine>]>>>,
    /// Total body bytes currently memoized, for the `CLOSED_MEMO_CAP_BYTES`
    /// budget check.
    closed_memo_bytes: usize,
}

impl OpenFenceHighlighter {
    /// Create an empty cache. The `parse_state`/`highlight_state` are seeded
    /// with the plain-text syntax purely as placeholders: the empty
    /// `fence_info` sentinel guarantees the first real
    /// [`highlight`](Self::highlight) call takes the rebuild branch and
    /// discards them in favour of the correct syntax.
    pub(crate) fn new(syn: &Syntect) -> Self {
        let highlighter = Highlighter::new(&syn.theme);
        Self {
            fence_info: String::new(),
            start_in_tail: 0,
            committed_source: String::new(),
            committed_lines: Vec::new(),
            rendered_theme: None,
            rendered_committed: Vec::new(),
            skip_committed_hint: None,
            // Seeded invalid; rebuilt on first highlight (see doc above).
            parse_state: ParseState::new(syn.syntax_set.find_syntax_plain_text()),
            highlight_state: HighlightState::new(&highlighter, ScopeStack::new()),
            closed_memo: HashMap::new(),
            closed_memo_bytes: 0,
        }
    }

    /// Supply a one-shot prefix-skip hint `(expected_start_in_tail, committed_count)`
    /// for the upcoming tail parse pass. Consumed (or discarded on mismatch)
    /// by the next open-block [`highlight_block`](Self::highlight_block) call.
    pub(crate) fn set_skip_committed_hint(&mut self, hint: Option<(usize, usize)>) {
        self.skip_committed_hint = hint;
    }

    /// Highlight a fenced block body from the streaming tail, routing to the
    /// right cache: the incremental open-block path when the body reaches the
    /// EOF of the tail (block still streaming), the closed-fence memo
    /// otherwise. Single entry point so the parser carries no cache policy.
    pub(crate) fn highlight_block(
        &mut self,
        syn: &Syntect,
        fence_info: &str,
        start_in_tail: usize,
        body_reaches_eof: bool,
        text: &str,
        code_background: AnsiStyle,
    ) -> Option<OpenFenceBlockHighlight> {
        if body_reaches_eof {
            let hint = self.skip_committed_hint.take();
            let (was_rebuilt, tentative) =
                self.advance_open_state(syn, fence_info, start_in_tail, text)?;
            let theme_key = CodeRenderThemeKey::current(code_background);
            let theme_changed = self.rendered_theme != Some(theme_key);
            if theme_changed {
                self.rendered_theme = Some(theme_key);
                self.rendered_committed.clear();
            }
            for hl in &self.committed_lines[self.rendered_committed.len()..] {
                self.rendered_committed.push(CachedRenderedCodeLine {
                    line: render_highlighted_code_line(hl, code_background),
                    plain_urls: scan_line_plain_urls(hl.text_without_newline()),
                });
            }

            let skip = match hint {
                Some((hint_start, hint_lines))
                    if !was_rebuilt
                        && !theme_changed
                        && hint_start == start_in_tail
                        && hint_lines <= self.committed_lines.len() =>
                {
                    hint_lines
                }
                _ => 0,
            };

            let delta_committed = self.committed_lines.len() - skip;
            let mut slice =
                Vec::with_capacity(delta_committed + usize::from(tentative.is_some()));
            slice.extend(self.committed_lines[skip..].iter().cloned());
            if let Some(last) = tentative {
                slice.push(last);
            }
            let pre_rendered_committed = self.rendered_committed[skip..].to_vec();

            Some(OpenFenceBlockHighlight {
                highlighted: HighlightedLines::Owned(slice),
                skipped_committed_lines: skip,
                open_fence_committed_lines: Some(self.committed_lines.len()),
                pre_rendered_committed,
            })
        } else {
            let highlighted = self.highlight_closed(syn, fence_info, text)?;
            Some(OpenFenceBlockHighlight {
                highlighted,
                skipped_committed_lines: 0,
                open_fence_committed_lines: None,
                pre_rendered_committed: Vec::new(),
            })
        }
    }

    /// Batch-highlight a **closed** fence body, memoized on
    /// `(fence_info, body)` behind `Arc<[Arc<HighlightedLine>]>`.
    fn highlight_closed(
        &mut self,
        syn: &Syntect,
        fence_info: &str,
        text: &str,
    ) -> Option<HighlightedLines> {
        if let Some(hit) = self.closed_memo.get(fence_info).and_then(|m| m.get(text)) {
            return Some(HighlightedLines::Shared(Arc::clone(hit)));
        }
        let lines = syntax_highlight_raw(Some(syn), fence_info, text)?;
        let shared: Arc<[Arc<HighlightedLine>]> = match lines {
            HighlightedLines::Shared(s) => s,
            HighlightedLines::Owned(v) => v.into(),
        };
        if self.closed_memo_bytes.saturating_add(text.len()) > CLOSED_MEMO_CAP_BYTES {
            self.closed_memo.clear();
            self.closed_memo_bytes = 0;
        }
        let prev = self
            .closed_memo
            .entry(fence_info.to_owned())
            .or_default()
            .insert(text.to_owned(), Arc::clone(&shared));
        debug_assert!(prev.is_none(), "miss-checked key cannot already exist");
        self.closed_memo_bytes += text.len();
        Some(HighlightedLines::Shared(shared))
    }

    /// Test-only view of memoized closed-fence body bytes.
    #[cfg(test)]
    pub(crate) fn closed_memo_bytes(&self) -> usize {
        self.closed_memo_bytes
    }

    /// Advance persisted syntect state over any newly appended lines of `text`,
    /// returning `(was_rebuilt, tentative_trailing_line)`.
    fn advance_open_state(
        &mut self,
        syn: &Syntect,
        fence_info: &str,
        start_in_tail: usize,
        text: &str,
    ) -> Option<(bool, Option<Arc<HighlightedLine>>)> {
        let needs_rebuild = fence_info != self.fence_info
            || start_in_tail != self.start_in_tail
            || !self.committed_prefix_matches(text);
        if needs_rebuild {
            let syntax = syn.find_syntax_for_fence_info(fence_info)?;
            let highlighter = Highlighter::new(&syn.theme);
            fence_info.clone_into(&mut self.fence_info);
            self.start_in_tail = start_in_tail;
            self.committed_source.clear();
            self.committed_lines.clear();
            self.rendered_committed.clear();
            self.parse_state = ParseState::new(syntax);
            self.highlight_state = HighlightState::new(&highlighter, ScopeStack::new());
        }

        if self.committed_source.len() == text.len() {
            return Some((needs_rebuild, None));
        }

        let highlighter = Highlighter::new(&syn.theme);
        let mut tentative: Option<Arc<HighlightedLine>> = None;
        for line in LinesWithEndings::from(&text[self.committed_source.len()..]) {
            if line.ends_with('\n') {
                let ops = match self.parse_state.parse_line(line, &syn.syntax_set) {
                    Ok(ops) => ops,
                    Err(_) => {
                        self.fence_info.clear();
                        self.committed_source.clear();
                        self.committed_lines.clear();
                        self.rendered_committed.clear();
                        return None;
                    }
                };
                let hl_line = Arc::new(HighlightedLine::from_segments(
                    line,
                    HighlightIterator::new(&mut self.highlight_state, &ops, line, &highlighter),
                ));
                self.committed_lines.push(hl_line);
                self.committed_source.push_str(line);
            } else {
                let mut parse_state = self.parse_state.clone();
                let mut highlight_state = self.highlight_state.clone();
                let ops = match parse_state.parse_line(line, &syn.syntax_set) {
                    Ok(ops) => ops,
                    Err(_) => {
                        self.fence_info.clear();
                        self.committed_source.clear();
                        self.committed_lines.clear();
                        self.rendered_committed.clear();
                        return None;
                    }
                };
                tentative = Some(Arc::new(HighlightedLine::from_segments(
                    line,
                    HighlightIterator::new(&mut highlight_state, &ops, line, &highlighter),
                )));
            }
        }

        Some((needs_rebuild, tentative))
    }

    /// Highlight the open block body `text` (the full body so far, append-only),
    /// reusing persisted syntect state where possible and returning all lines.
    #[cfg(test)]
    fn highlight(
        &mut self,
        syn: &Syntect,
        fence_info: &str,
        start_in_tail: usize,
        text: &str,
    ) -> Option<Vec<Arc<HighlightedLine>>> {
        let (_, tentative) = self.advance_open_state(syn, fence_info, start_in_tail, text)?;
        let mut out = Vec::with_capacity(self.committed_lines.len() + usize::from(tentative.is_some()));
        out.extend(self.committed_lines.iter().cloned());
        if let Some(last) = tentative {
            out.push(last);
        }
        Some(out)
    }

    /// Whether the committed prefix is still a prefix of `text` (append-only
    /// safety check) using a single contiguous byte-slice comparison.
    #[inline]
    fn committed_prefix_matches(&self, text: &str) -> bool {
        text.as_bytes().starts_with(self.committed_source.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use syntect::util::LinesWithEndings;

    use super::*;
    use crate::syntax::test_syntect;

    /// Batch reference highlight, mirroring `syntax::syntax_highlight_raw`.
    fn batch(syn: &Syntect, fence: &str, text: &str) -> Vec<Arc<HighlightedLine>> {
        let mut hl = syn
            .highlight_lines_for_fence_info(fence)
            .expect("syntax for fence");
        LinesWithEndings::from(text)
            .map(|line| {
                let segments = hl
                    .highlight_line(line, &syn.syntax_set)
                    .expect("highlight line");
                Arc::new(HighlightedLine::from_segments(line, segments))
            })
            .collect()
    }

    #[test]
    fn append_only_growth_matches_fresh_full_highlight() {
        let syn = test_syntect();
        let full = "foo: 1\nbar:\n  - a\n  - b\nbaz: true\n";
        let mut cache = OpenFenceHighlighter::new(syn);
        for end in 1..=full.len() {
            if !full.is_char_boundary(end) {
                continue;
            }
            let got = cache.highlight(syn, "yaml", 0, &full[..end]).expect("hl");
            assert_eq!(got, batch(syn, "yaml", &full[..end]), "prefix len {end}");
        }
    }

    #[test]
    fn non_append_edit_rebuilds_cleanly() {
        let syn = test_syntect();
        let mut cache = OpenFenceHighlighter::new(syn);
        let initial = "alpha: 1\nbeta: 2\ngamma: 3\n";
        let first = cache.highlight(syn, "yaml", 0, initial).expect("hl");
        assert_eq!(first, batch(syn, "yaml", initial));

        // Mutating an earlier committed line invalidates the prefix check and
        // rebuilds from scratch without retaining stale lines.
        let replaced = "alpha: 999\nbeta: 2\n";
        let second = cache.highlight(syn, "yaml", 0, replaced).expect("hl");
        assert_eq!(second, batch(syn, "yaml", replaced));
    }

    #[test]
    fn fence_change_invalidates() {
        let syn = test_syntect();
        let text = "let x = 1;\nfn main() {}\n";
        let mut cache = OpenFenceHighlighter::new(syn);
        let _ = cache.highlight(syn, "yaml", 0, text).expect("hl yaml");
        let got = cache.highlight(syn, "rust", 0, text).expect("hl rust");
        assert_eq!(got, batch(syn, "rust", text));
    }

    #[test]
    fn start_offset_change_invalidates() {
        let syn = test_syntect();
        let mut cache = OpenFenceHighlighter::new(syn);
        let a = "alpha: 1\nbeta: 2\n";
        let _ = cache.highlight(syn, "yaml", 0, a).expect("hl a");
        let b = "gamma: 3\ndelta: 4\n";
        let got = cache.highlight(syn, "yaml", 42, b).expect("hl b");
        assert_eq!(got, batch(syn, "yaml", b));
    }

    #[test]
    fn unknown_fence_returns_none() {
        let syn = test_syntect();
        let mut cache = OpenFenceHighlighter::new(syn);
        assert!(
            cache
                .highlight(syn, "definitely-not-a-language-xyz", 0, "data\n")
                .is_none(),
        );
    }

    // ── highlight_closed (closed-fence memo) ─────────────────────────

    #[test]
    fn closed_memo_matches_batch_and_shares_arc_slice_on_hit() {
        let syn = test_syntect();
        let mut cache = OpenFenceHighlighter::new(syn);
        let body = "fn answer(x: u64) -> u64 {\n    x.wrapping_mul(42)\n}\n";

        let first = cache.highlight_closed(syn, "rust", body).expect("hl");
        assert_eq!(&*first, batch(syn, "rust", body).as_slice());
        assert_eq!(cache.closed_memo_bytes(), body.len());

        let second = cache.highlight_closed(syn, "rust", body).expect("hl");
        assert_eq!(second, first);
        assert_eq!(cache.closed_memo_bytes(), body.len());
        match (&first, &second) {
            (HighlightedLines::Shared(a), HighlightedLines::Shared(b)) => {
                assert!(Arc::ptr_eq(a, b), "memo hit must share the exact Arc slice");
            }
            _ => panic!("closed_memo must return HighlightedLines::Shared"),
        }
    }

    #[test]
    fn closed_memo_distinguishes_fence_info_and_body() {
        let syn = test_syntect();
        let mut cache = OpenFenceHighlighter::new(syn);
        let body_a = "key: value\n";
        let body_b = "other: thing\n";

        let yaml_a = cache.highlight_closed(syn, "yaml", body_a).expect("hl");
        let yaml_b = cache.highlight_closed(syn, "yaml", body_b).expect("hl");
        let rust_a = cache.highlight_closed(syn, "rust", body_a).expect("hl");

        assert_eq!(&*yaml_a, batch(syn, "yaml", body_a).as_slice());
        assert_eq!(&*yaml_b, batch(syn, "yaml", body_b).as_slice());
        assert_eq!(&*rust_a, batch(syn, "rust", body_a).as_slice());
    }

    #[test]
    fn closed_memo_does_not_disturb_open_block_state() {
        let syn = test_syntect();
        let mut cache = OpenFenceHighlighter::new(syn);
        let closed = "name: pinned\n";
        let full = "a = 1\nb = 2\nc = 3\n";
        for end in 1..=full.len() {
            if !full.is_char_boundary(end) {
                continue;
            }
            let _ = cache.highlight_closed(syn, "yaml", closed).expect("memo");
            let got = cache.highlight(syn, "python", 7, &full[..end]).expect("hl");
            assert_eq!(got, batch(syn, "python", &full[..end]), "prefix len {end}");
        }
        assert_eq!(cache.closed_memo_bytes(), closed.len());
    }

    #[test]
    fn closed_memo_cap_overflow_keeps_output_correct() {
        let syn = test_syntect();
        let mut cache = OpenFenceHighlighter::new(syn);
        let filler = "x".repeat(CLOSED_MEMO_CAP_BYTES / 4);
        for i in 0..6 {
            let body = format!("key_{i}: \"{filler}\"\n");
            let got = cache.highlight_closed(syn, "yaml", &body).expect("hl");
            assert_eq!(&*got, batch(syn, "yaml", &body).as_slice(), "iteration {i}");
        }
        assert!(cache.closed_memo_bytes() <= CLOSED_MEMO_CAP_BYTES);
    }

    /// Attribute a finite synthetic open fence across incremental highlighting
    /// and full `StreamingMarkdownRenderer` end-of-fence growth frames.
    #[test]
    #[ignore = "open-fence performance measurement; run optimized with --nocapture"]
    fn measure_open_fence_parse_and_copy_costs() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        let syn = test_syntect();
        for count in [256, 1024, 4096] {
            let source: String = (0..count)
                .map(|index| format!("entry_{index:06}: [true, 123, \"streamed value\"]\n"))
                .collect();
            let mut cache = OpenFenceHighlighter::new(syn);
            let mut end = 0;
            let mut copied_committed_text_bytes = 0u64;
            let mut previous_arcs: Vec<Arc<HighlightedLine>> = Vec::new();
            let started = Instant::now();
            for line in LinesWithEndings::from(&source) {
                end += line.len();
                let output = cache.highlight(syn, "yaml", 0, &source[..end]).unwrap();
                // Count any committed line whose Arc identity changed (which
                // would indicate a re-allocation/copy of an already-committed line).
                for (prev, curr) in previous_arcs.iter().zip(output.iter()) {
                    if !Arc::ptr_eq(prev, curr) {
                        copied_committed_text_bytes += curr.len() as u64;
                    }
                }
                assert_eq!(output.len(), cache.committed_lines.len());
                previous_arcs = output;
                black_box(&previous_arcs);
            }
            let incremental_us = started.elapsed().as_micros();
            assert_eq!(copied_committed_text_bytes, 0);
            assert_eq!(cache.committed_lines, batch(syn, "yaml", &source));

            let highlighter = Highlighter::new(&syn.theme);
            let mut parse = ParseState::new(syn.find_syntax_for_fence_info("yaml").unwrap());
            let mut state = HighlightState::new(&highlighter, ScopeStack::new());
            let mut parse_time = Duration::ZERO;
            let mut style_time = Duration::ZERO;
            let mut reference = Vec::new();
            for line in LinesWithEndings::from(&source) {
                let started = Instant::now();
                let ops = parse.parse_line(line, &syn.syntax_set).unwrap();
                parse_time += started.elapsed();
                let started = Instant::now();
                let highlighted = Arc::new(HighlightedLine::from_segments(
                    line,
                    HighlightIterator::new(&mut state, &ops, line, &highlighter),
                ));
                style_time += started.elapsed();
                reference.push(highlighted);
            }
            assert_eq!(reference, cache.committed_lines);

            const REPEATS: u32 = 16;
            let started = Instant::now();
            for _ in 0..REPEATS {
                black_box(cache.committed_lines.clone());
            }
            let clone_us = started.elapsed().as_micros() / u128::from(REPEATS);
            let started = Instant::now();
            for _ in 0..REPEATS {
                assert!(black_box(
                    cache.committed_prefix_matches(black_box(&source))
                ));
            }
            let prefix_us = started.elapsed().as_micros() / u128::from(REPEATS);

            let last_line_start = source[..source.len() - 1].rfind('\n').unwrap() + 1;
            let (batch_output, _) = crate::render_markdown_ratatui_full(
                &format!("```yaml\n{source}"),
                crate::style::test_style::STYLE,
                true,
                Some(syn),
            );
            let mut growth_frames_us = Vec::new();
            for _ in 0..8 {
                let mut renderer =
                    crate::StreamingMarkdownRenderer::new(crate::style::test_style::STYLE, true);
                renderer.push_and_render("```yaml\n", Some(syn));
                renderer.push_and_render(&source[..last_line_start], Some(syn));
                let started = Instant::now();
                renderer.push_and_render(&source[last_line_start..], Some(syn));
                growth_frames_us.push(started.elapsed().as_micros());
                assert_eq!(renderer.view().lines, batch_output.lines);
                assert_eq!(
                    renderer.view().line_source_map,
                    batch_output.line_source_map
                );
            }
            growth_frames_us.sort_unstable();
            let growth_frame_median_us = growth_frames_us[growth_frames_us.len() / 2];
            let growth_frame_max_us = growth_frames_us.last().unwrap();
            eprintln!(
                "MD_MEASURE lines={count} source_bytes={} returned_text_bytes={copied_committed_text_bytes} incremental_total_us={incremental_us} parse_total_us={} style_output_total_us={} warmed_clone_us={clone_us} prefix_check_us={prefix_us} growth_frame_median_us={growth_frame_median_us} growth_frame_max_us={growth_frame_max_us}",
                source.len(),
                parse_time.as_micros(),
                style_time.as_micros(),
            );
        }
    }
}
