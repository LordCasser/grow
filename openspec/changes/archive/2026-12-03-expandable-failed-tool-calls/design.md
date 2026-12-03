# Design: expandable-failed-tool-calls

## 1. Error Text Preservation (`grow-runtime` + `pager::stream::tracker`)
- `crates/grow-runtime/src/controller.rs::extract_tool_error_text`: check `/error/details/message`, `/error/details/reason`, `/error/details/error`, and `/error/message` before falling back to `errorCode` / `/error/code`.
- `crates/codegen/pager/src/stream/tracker.rs`:
  - Add `unwrap_error_message(raw: &str)` to unwrap Solaris JSON error receipts (`{"error":{"code":...,"message":...}}` / `{"error":{"details":{"message":...}}}` / `{"error":"..."}`) into clean human-readable text.
  - Add `extract_tool_failure_message(tc, fallback)` preserving `"Cancelled"` on cancelled lifecycle and using `unwrap_error_message(&content_text(tc))` before generic fallback strings.
  - Wire into `ListDir`, `LSP`, `UseTool`, `Execute`, `Read`, `Edit` (`extract_edit_error` keeping specific `SearchReplaceOutput` messages + `content_text` fallback), `Search`, `WebFetch`, `IntegrationSearch`, and `Other` so error text is never duplicated in `output` nor replaced with bare `"Search failed"` / `"Fetch failed"` / `"Edit failed"`.

## 2. Uniform Foldability & Inline Error Rendering (`scrollback/blocks/tool/*.rs`)
- `ReadToolCallBlock`: `is_foldable() => self.has_content() || self.error.is_some()`, render error via `render_structured_error_lines`.
- `ListDirToolCallBlock`: `is_foldable() => !self.output.is_empty() || self.error.is_some()`, render error via `render_structured_error_lines` in expanded mode.
- `SearchToolCallBlock`: `is_foldable() => true`, render error via `render_structured_error_lines` in expanded mode instead of `(no results)`.
- `WebFetchToolCallBlock`: `is_foldable() => self.output.is_some() || self.error.is_some()`, render error via `render_structured_error_lines` in expanded mode.
- `IntegrationSearchToolCallBlock`: `is_foldable() => !self.results.is_empty() || self.error.is_some()`, wrap error cleanly via `render_structured_error_lines`.
- `ExecuteToolCallBlock`: render `self.error` whenever `self.output.as_deref().is_none_or(str::is_empty)` (fixing empty-output failed commands where `output == Some("")`), wrapped cleanly via `render_structured_error_lines`.
- `EditToolCallBlock`: render `self.error` wrapped in `theme.accent_error` via `render_structured_error_lines` (keeping `is_foldable() => !self.hunks.is_empty() || self.error.is_some()`).

## 3. Detail Viewer (`views/block_viewer.rs`)
- `for_edit`: when `edit.hunks.is_empty()` and `edit.error.is_some()`, open an error-only viewer (matching `for_read`) instead of returning `None`.
- `for_web_fetch`: render `fetch.error` in `theme.accent_error` when present (alongside or instead of `fetch.output`).
- `for_integration_search`: render `st.error` in `theme.accent_error` when present.
