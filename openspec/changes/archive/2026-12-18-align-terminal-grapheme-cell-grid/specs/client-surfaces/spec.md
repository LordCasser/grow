## ADDED Requirements

### Requirement: Inline ANSI segmentation and terminal output emulator preserve grapheme cell boundaries

Inline ANSI line segmentation (`ratatui-inline`) and virtual terminal command output rendering (`pager-render` `TermSink`) SHALL measure display column widths and advance or wrap cursor positions strictly by extended Unicode grapheme clusters rather than individual Unicode scalar values. Inline ANSI segmentation SHALL NOT split a multi-scalar grapheme cluster (including variation-selector emoji, ZWJ sequences, regional indicator flags, skin-tone modifiers, and combining mark sequences, even when zero-width SGR escapes appear adjacent to or within the cluster) across wrapped line segments, and SHALL carry active SGR styling cleanly across wrapped segments. The virtual terminal output grid SHALL advance the cursor by 2 columns for double-width graphemes, merge trailing grapheme continuation code points (including `U+FE0F` widening a base symbol from 1 column to 2 columns) into the preceding base cell when no cursor movement intervened, and blank the orphaned partner cell whenever a cursor overwrite or `CSI K` erase splits an existing double-width cell.

#### Scenario: Inline ANSI wrapping preserves variation-selector and ZWJ emoji boundaries
- **WHEN** `split_into_line_segments` wraps an ANSI-styled line containing CJK text, `⚠️` (`U+26A0 U+FE0F`), ZWJ emoji (`👨‍👩‍👧‍👦`), and combining marks at a narrow column width
- **THEN** each emitted segment's visible display width never exceeds the target width (except a single grapheme wider than a 1-column viewport, which stays intact), no grapheme cluster is split across segments, and SGR styling is preserved across segment breaks.

#### Scenario: Combining cluster spanning an inline SGR escape stays together
- **WHEN** `split_into_line_segments` processes a base character and its combining mark separated by an inline SGR sequence right at a wrap boundary
- **THEN** the combined grapheme cluster wraps together as one unit without leaving an orphaned combining mark at the start of the next line, while keeping the inline SGR escape bytes intact.

#### Scenario: Terminal output carriage-return and cursor movement align across wide CJK and emoji output
- **WHEN** simulated terminal output writes double-width CJK characters or emoji followed by `\r`, `\x08`, `CSI D`, or `CSI K` to overwrite or erase a prefix of the line
- **THEN** `TermSink` tracks the 2-column width of each wide grapheme accurately, aligns overwrites to exact terminal display columns, and replaces any half-overwritten wide grapheme partner column with a space instead of shifting trailing text or leaving ghost characters.

#### Scenario: Terminal output merges multi-scalar grapheme continuations and VS16 width upgrades
- **WHEN** simulated terminal output emits a base character followed immediately by combining marks, `U+FE0F` variation selector, or ZWJ sequence code points without intervening cursor movement
- **THEN** `TermSink` merges the continuation code points into the base grapheme cell and upgrades cursor advancement to 2 columns when `U+FE0F` or ZWJ forms a double-width emoji cluster.
