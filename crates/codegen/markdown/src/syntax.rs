//! Syntax highlighting support using syntect.
//!
//! This module provides the `Syntect` struct which holds the syntax definitions
//! and theme for code block highlighting.

use std::io::Cursor;
use std::path::Path;

use syntect::{
    easy::HighlightLines,
    highlighting::{Theme as SyntectTheme, ThemeSet},
    parsing::{SyntaxReference, SyntaxSet},
};

/// Syntax highlighting configuration.
///
/// Holds the theme and syntax definitions for code highlighting.
/// Create one instance and pass it to the markdown renderer.
pub struct Syntect {
    /// The color theme for syntax highlighting.
    pub theme: SyntectTheme,
    /// The syntax definitions (supports 250+ languages via two-face).
    pub syntax_set: SyntaxSet,
}

impl Syntect {
    /// Create a new Syntect instance from theme bytes.
    ///
    /// The theme bytes should be a TextMate `.tmTheme` file.
    /// Uses two-face's extended syntax set with 250+ languages.
    ///
    /// # Example
    ///
    /// ```ignore
    /// let syntect = Syntect::new(include_bytes!("assets/tokyo-night.tmTheme"));
    /// ```
    pub fn new(theme_bytes: &[u8]) -> Self {
        let mut cursor = Cursor::new(theme_bytes);
        let theme = ThemeSet::load_from_reader(&mut cursor).expect("Failed to load theme");
        // Use two-face's extended syntax set which includes 250+ languages from bat
        let syntax_set = two_face::syntax::extra_newlines();
        Self { theme, syntax_set }
    }

    /// Find a syntax definition by file path extension.
    pub fn find_syntax_by_file_path(&self, file_path: &Path) -> Option<&SyntaxReference> {
        let ext = file_path.extension()?.to_str()?;
        self.syntax_set.find_syntax_by_extension(ext)
    }

    /// Find a syntax definition by language token (e.g., "rust", "python").
    pub fn find_syntax_by_token(&self, token: &str) -> Option<&SyntaxReference> {
        self.syntax_set.find_syntax_by_token(token)
    }

    /// Create a highlighter for the given file path.
    pub fn highlight_lines_by_file_path(&self, file_path: &Path) -> Option<HighlightLines<'_>> {
        Some(HighlightLines::new(
            self.find_syntax_by_file_path(file_path)?,
            &self.theme,
        ))
    }

    /// Create a highlighter for the given language token.
    pub fn highlight_lines_for_token(&self, token: &str) -> Option<HighlightLines<'_>> {
        Some(HighlightLines::new(
            self.find_syntax_by_token(token)?,
            &self.theme,
        ))
    }

    /// Highlighter for a fenced code block *info* string: a normal language token
    /// (e.g. `rust`, `python`), or a **line-range citation** of the form
    /// `lineStart:lineEnd:path/to/file.ext` where the syntax is resolved the same
    /// way as [`Syntect::highlight_lines_by_file_path`] (see
    /// [`Syntect::find_syntax_by_file_path`]).
    ///
    /// If the string matches the citation form but no syntax is found for the
    /// path, this falls back to [`Syntect::find_syntax_by_token`] with the full
    /// `fence_info` string, so plain ` ```lang` blocks keep working and odd
    /// citations degrade like the pre-citation code path.
    pub fn highlight_lines_for_fence_info(&self, fence_info: &str) -> Option<HighlightLines<'_>> {
        Some(HighlightLines::new(
            self.find_syntax_for_fence_info(fence_info)?,
            &self.theme,
        ))
    }

    /// Resolve the [`SyntaxReference`] for a fenced code block *info* string,
    /// using the SAME rules as [`Syntect::highlight_lines_for_fence_info`]:
    /// a `lineStart:lineEnd:path` citation resolves by file path, otherwise
    /// (or if the path has no known syntax) it falls back to a language token.
    ///
    /// Exposed so the incremental open-fence highlighter can build its own
    /// resumable `ParseState`/`HighlightState` against exactly the syntax the
    /// batch `HighlightLines` path would have used — keeping the two
    /// byte-identical.
    pub(crate) fn find_syntax_for_fence_info(&self, fence_info: &str) -> Option<&SyntaxReference> {
        if let Some((_, _, path)) = parse_line_citation_fence_info(fence_info)
            && let Some(s) = self.find_syntax_by_file_path(Path::new(path))
        {
            return Some(s);
        }
        self.find_syntax_by_token(fence_info)
    }
}

/// ```text
/// lineStart:lineEnd:path/to/file.ext
/// ```
///
/// The path is the segment after the **second** colon; it is then parsed with
/// [`Path::new`]. Paths with extra colons in the first two segments (e.g. some
/// Windows `C:...` forms) are not supported; use a repo-relative or
/// forward-slash form.
fn parse_line_citation_fence_info(info: &str) -> Option<(&str, &str, &str)> {
    let mut it = info.splitn(3, ':');
    let start = it.next()?;
    let end = it.next()?;
    let path = it.next()?;
    if start.is_empty() || !start.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if end.is_empty() || !end.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if path.is_empty() {
        return None;
    }
    Some((start, end, path))
}

/// Compact, immutable syntax-highlighted source line.
///
/// Stores the line's source text once (`Box<str>`) together with contiguous
/// `(SyntectStyle, start, end)` byte ranges into `text`. Wrapping in `Arc`
/// allows streaming passes and closed-fence memos to share committed lines
/// without per-token `String` allocations or deep copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightedLine {
    text: Box<str>,
    spans: Box<[(syntect::highlighting::Style, u32, u32)]>,
}

impl HighlightedLine {
    /// Construct a [`HighlightedLine`] from a single `LinesWithEndings` slice
    /// and its contiguous `syntect` token slices.
    pub(crate) fn from_segments<'a>(
        line: &str,
        segments: impl IntoIterator<Item = (syntect::highlighting::Style, &'a str)>,
    ) -> Self {
        debug_assert!(
            !line.strip_suffix('\n').unwrap_or(line).contains('\n'),
            "HighlightedLine must represent at most one newline-terminated line"
        );
        let mut offset = 0usize;
        let mut spans = Vec::new();
        for (style, piece) in segments {
            let end = offset + piece.len();
            debug_assert_eq!(&line[offset..end], piece);
            spans.push((style, offset as u32, end as u32));
            offset = end;
        }
        debug_assert_eq!(offset, line.len());
        Self {
            text: line.into(),
            spans: spans.into_boxed_slice(),
        }
    }

    /// Full source slice for this line (including trailing `\n` when committed).
    #[inline]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Source slice without a trailing `\n` (matching the rendered `Line` text).
    #[inline]
    pub fn text_without_newline(&self) -> &str {
        self.text.strip_suffix('\n').unwrap_or(&self.text)
    }

    /// Byte length of this line (including trailing `\n` when present).
    #[inline]
    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// Whether this line has zero bytes.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Iterate `(SyntectStyle, &str)` segments in source order.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (syntect::highlighting::Style, &str)> + '_ {
        self.spans
            .iter()
            .map(move |&(style, start, end)| (style, &self.text[start as usize..end as usize]))
    }
}

/// Sequence of highlighted lines backed either by an `Arc` slice (`O(1)`
/// closed-fence memo hits) or an owned vector of `Arc<HighlightedLine>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HighlightedLines {
    Shared(std::sync::Arc<[std::sync::Arc<HighlightedLine>]>),
    Owned(Vec<std::sync::Arc<HighlightedLine>>),
}

impl std::ops::Deref for HighlightedLines {
    type Target = [std::sync::Arc<HighlightedLine>];

    #[inline]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Shared(slice) => slice,
            Self::Owned(vec) => vec,
        }
    }
}

impl From<Vec<std::sync::Arc<HighlightedLine>>> for HighlightedLines {
    fn from(lines: Vec<std::sync::Arc<HighlightedLine>>) -> Self {
        Self::Owned(lines)
    }
}

impl From<std::sync::Arc<[std::sync::Arc<HighlightedLine>]>> for HighlightedLines {
    fn from(lines: std::sync::Arc<[std::sync::Arc<HighlightedLine>]>) -> Self {
        Self::Shared(lines)
    }
}

/// Syntax highlight code, returning compact immutable lines.
///
/// `fence_info` is the fenced code block *info* string (language tag or
/// `lineStart:lineEnd:path` citation form); see
/// [`Syntect::highlight_lines_for_fence_info`]. Lives here (not in `parse`)
/// so both the parser and the streaming highlighter caches depend one-way on
/// `syntax`.
pub(crate) fn syntax_highlight_raw(
    syntect: Option<&Syntect>,
    fence_info: &str,
    text: &str,
) -> Option<HighlightedLines> {
    use std::sync::Arc;
    use syntect::util::LinesWithEndings;

    let syn = syntect?;
    let mut hl = syn.highlight_lines_for_fence_info(fence_info)?;
    let mut lines = Vec::new();
    for line in LinesWithEndings::from(text) {
        let highlighted = hl.highlight_line(line, &syn.syntax_set).ok()?;
        lines.push(Arc::new(HighlightedLine::from_segments(line, highlighted)));
    }
    Some(HighlightedLines::Owned(lines))
}

/// Get a shared Syntect instance for tests.
///
/// This loads the tokyo-night theme bundled with the crate.
/// Uses a static OnceLock for efficiency in test runs.
#[cfg(any(test, fuzzing))]
#[allow(dead_code)]
pub fn test_syntect() -> &'static Syntect {
    use std::sync::OnceLock;
    static TEST_SYNTECT: OnceLock<Syntect> = OnceLock::new();
    TEST_SYNTECT.get_or_init(|| Syntect::new(include_bytes!("../assets/tokyo-night.tmTheme")))
}

#[cfg(test)]
mod tests {
    use super::parse_line_citation_fence_info;

    #[test]
    fn line_citation_fence_parses_start_end_path() {
        assert_eq!(
            parse_line_citation_fence_info("37:65:crates/example/src/tools/read.rs"),
            Some(("37", "65", "crates/example/src/tools/read.rs"))
        );
    }

    #[test]
    fn line_citation_rejects_non_numeric_line() {
        assert_eq!(parse_line_citation_fence_info("37:ab:file.rs"), None);
    }

    #[test]
    fn line_citation_rejects_plain_lang_token() {
        assert_eq!(parse_line_citation_fence_info("rust"), None);
        assert_eq!(parse_line_citation_fence_info(""), None);
    }

    #[test]
    fn highlight_lines_for_fence_info_resolves_citation_path_to_rust() {
        let s = super::test_syntect();
        assert!(
            s.highlight_lines_for_fence_info("37:65:crates/codegen/markdown/src/parse.rs")
                .is_some()
        );
    }

    #[test]
    fn highlight_lines_for_fence_info_still_accepts_rust_token() {
        let s = super::test_syntect();
        assert!(s.highlight_lines_for_fence_info("rust").is_some());
    }
}
