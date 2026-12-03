# Proposal: expandable-failed-tool-calls

## Why
Failed tool calls in the scrollback (such as `◆ Read handoffs.md`, `List`, `Search`, `WebFetch`, and `IntegrationSearch`) currently return `is_foldable() == false` when an error occurs, showing a non-expandable red diamond (`◆`) where double-clicking does nothing. Several tool block variants also omit error rendering in expanded/detail-viewer modes, and `StreamUpdateTracker` / `grow-runtime` discard or leave Solaris JSON error wrappers raw instead of displaying the concrete failure reason.

## What Changes
- Make every `ToolCallBlock` variant (`Read`, `ListDir`, `Search`, `WebFetch`, `IntegrationSearch`, `Execute`, `Edit`, `UseTool`, `Other`, `Skill`) foldable when `error.is_some()` so double-clicking toggles inline error details cleanly wrapped in `theme.accent_error`.
- Render error reasons cleanly in expanded scrollback output for `Read`, `ListDir`, `Search`, `WebFetch`, `IntegrationSearch`, `Edit`, and empty-output `Execute` blocks, and in `BlockViewerPane` (`Enter`) for error-only `Edit`, `WebFetch`, and `IntegrationSearch` blocks.
- Preserve specific tool error reasons end-to-end in `grow-runtime::extract_tool_error_text` (checking `/error/details/message`) and `pager::stream::tracker` (unwrapping Solaris JSON error receipts and replacing hardcoded `"Search failed"` / `"Fetch failed"` / `"Edit failed"` placeholders when concrete error text is present).
