## ADDED Requirements

### Requirement: Unquoted Markdown prose references require unambiguous multi-segment path boundaries
Markdown prose reference compaction SHALL NOT turn inline-code-adjacent tokens, tokens containing CJK sentence punctuation, or single-segment `/...` strings into compacted `file://` hyperlinks.

#### Scenario: Slash immediately following inline code in Chinese prose stays plain text
- **WHEN** Markdown renders `` `arraylength`/数组读取）开始，它是其中最小且依赖已满足的一项。你希望我先补上述 OpenSpec ``
- **THEN** the `/` and following Chinese clause render as ordinary unlinked text without losing `/` or applying link styling.

#### Scenario: Multi-segment absolute paths still compact cleanly
- **WHEN** Markdown renders a standalone long path such as `/Users/example/workspace/project/crates/codegen/markdown/src/parse.rs`
- **THEN** it compacts to its basename hyperlink as before.

### Requirement: Paginated history loads cleanly across folded main transcripts and child conversations
`AgentView` history page requests SHALL address the view's own `conversation_id` (`"main"` or child conversation ID), trigger boundary paging even when the current loaded page fits within the viewport height, and auto-fill partial `Latest` pages when verb-group folding leaves the viewport underfilled while older history remains.

#### Scenario: Child conversation scrollback pages its own conversation history
- **WHEN** a fullscreen child conversation view requests an older history page at the top boundary
- **THEN** `Effect::ReadHistoryPage` carries that child's `conversation_id` instead of `"main"`.

#### Scenario: Folded partial history page chains older pages to allow upward scrolling
- **WHEN** a resumed session loads a partial `Latest` page (`has_older == true`) whose folded content height does not exceed the viewport
- **THEN** the pager automatically fetches older pages until the viewport overflows or history is exhausted, and scrollbar top clicks continue paging older history.

### Requirement: File edit default expansion is configurable and pending edits do not stay stuck expanded
Pager SHALL expose a live-updating `edit_expanded_by_default` setting persisted to `[pager.scrollback.blocks.edit].expanded_by_default` in `$GROW_HOME/config.toml` (default `false`), and pending `Edit` tool placeholders missing `raw_input` SHALL NOT lock completed edits into `DisplayMode::Expanded`.

#### Scenario: Settled Edit respects edit_expanded_by_default = false
- **WHEN** an `Edit` tool call transitions from a pending placeholder without `raw_input` to a completed single-file edit with `edit_expanded_by_default == false`
- **THEN** the settled `Edit` entry displays collapsed to one line (and stays hidden inside a folded verb group) unless manually pinned expanded.

#### Scenario: Toggling edit_expanded_by_default updates existing unpinned edits live
- **WHEN** the user toggles `edit_expanded_by_default` in Settings
- **THEN** the setting persists to `$GROW_HOME/config.toml` and immediately expands or collapses existing unpinned `Edit` blocks across open scrollbacks.

### Requirement: ReadArtifact preserves Solaris byte-range payload, provenance, and Read-family folding
Runtime SHALL preserve Solaris `read_artifact` structured output (`artifactRef`, `text`, `nextOffset`, `totalBytes`, `done`), map `"not-executed"` and `"backgrounded"` tool statuses accurately, and enrich `read_artifact` with lightweight source attribution when the referenced artifact came from an earlier tool call in the session. Pager SHALL render `read_artifact` with source and byte-range progress, expandable text content, and Read-family verb-group folding instead of bare cyan system rows.

#### Scenario: Consecutive read_artifact calls fold cleanly and show byte range when expanded
- **WHEN** a session executes `read_file`, multiple `read_artifact` slices, and commands in sequence
- **THEN** the `read_artifact` entries fold into the surrounding activity group (`Read N artifacts`) without breaking it, and display their source/ref, byte range (`start–end / total`), completion state, and readable slice text when opened.

### Requirement: Child conversations display concise semantic titles via dispatch convention or sideband summary
Runtime SHALL accept an optional `Title: <concise title>` first-line prefix in child `conversation_spawn` prompts and otherwise run a single non-blocking tool-free sideband title summarization per child conversation, caching the concise title in session metadata and emitting `RuntimeEvent::SubagentUpdated`.

#### Scenario: Explicit Title prefix is adopted immediately without sideband call
- **WHEN** a coordinator spawns a child conversation whose prompt begins with `Title: Verify L02 static fields`
- **THEN** the child conversation's displayed description immediately uses `Verify L02 static fields`.

#### Scenario: Raw prompt without Title prefix is summarized asynchronously via sideband
- **WHEN** a coordinator spawns a child conversation with a multi-line or command-heavy prompt lacking a `Title:` prefix
- **THEN** the child initially displays a cleaned fallback preview and updates via `RuntimeEvent::SubagentUpdated` once the tool-free sideband summary completes.
