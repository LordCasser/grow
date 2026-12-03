## MODIFIED Requirements

### Requirement: Parent-to-subagent initial prompt renders as a distinct delegated prompt block
Child conversations MUST render the initial prompt delegated by their parent conversation as a distinct delegated user-prompt block (accent stripe, `Delegated from <parent>` header, elevated prompt band, foldable and copyable) across both live execution and history replay without duplication. Multi-line delegated prompts SHALL default to a compact two-line collapsed layout: a header carrying a `▸` disclosure indicator and the exact hidden visual line count (`· +N lines`), followed by a single-line body preview; expanded foldable delegated prompts SHALL display `▾` in the header and all body lines, while single-line non-foldable delegated prompts SHALL display `↳` without a fold count.

#### Scenario: Opening a live running subagent shows its delegated task prompt
- **WHEN** `RuntimeEvent::SubagentUpdated` or `RuntimeEvent::Snapshot` delivers a child conversation's `initial_prompt`
- **THEN** the child scrollback displays a delegated `UserPromptBlock` at the top of the transcript before assistant output, and subsequent refreshes with the same child identity do not duplicate the block

#### Scenario: Replaying a Solaris v3 child conversation preserves the delegated prompt styling
- **WHEN** Pager projects a child conversation from a Solaris v3 `journal.jsonl` (`changes` batch format) via seed-history or offline transcript replay
- **THEN** the child's opening user message is parsed and rendered as a delegated `UserPromptBlock` carrying the same stable identity so prepending seed history never duplicates the live block

#### Scenario: Long delegated prompt collapses to header disclosure plus one preview line
- **WHEN** a child conversation receives a multi-line delegated prompt
- **THEN** its default collapsed layout occupies 2 content lines (header `▸ Delegated from <parent> [→ <agent>] · +N lines` and 1 body preview line), and toggling expansion switches the header to `▾` and reveals the full prompt text.

## ADDED Requirements

### Requirement: Prompt folding honors sticky-header height budgets with disclosure indicators and accurate visual line counts
`UserPromptBlock` SHALL honor `BlockContext.max_lines` so sticky headers never hard-clip body text, disclosure indicators, or bottom padding, and `EntryRenderer::estimate_content_lines` SHALL size unmeasured collapsed `UserPromptBlock` entries to match their rendered collapsed height. Hidden-line counts SHALL reflect exact wrapped visual lines at the current width. Ordinary foldable user prompts SHALL render a dedicated muted disclosure footer (`▸ +N lines` when collapsed, `▾ Collapse` when expanded, excluded from text selection) instead of appending inline `(+N lines)` suffixes onto the end of content lines.

#### Scenario: Sticky-pinned delegated or long user prompt never clips mid-sentence without its disclosure indicator
- **WHEN** a long delegated or ordinary user prompt is scrolled above the viewport and pinned as a sticky header (measured or lazily estimated, or shrunk via `ctx.max_lines`)
- **THEN** `UserPromptBlock::output` fits within `ctx.max_lines`, retains bottom padding when `render_height >= 3`, and keeps its `▸` disclosure indicator and exact `+N lines` count visible.

#### Scenario: Ordinary long user prompt uses dedicated disclosure footer without inline count collision
- **WHEN** an ordinary user prompt wraps beyond 3 visual lines
- **THEN** collapsed mode shows 2 clean body preview lines followed by a non-selectable `▸ +N lines` footer row reporting the exact hidden visual line count, and expanded mode shows all body lines followed by a non-selectable `▾ Collapse` footer row.
