# Tasks: expandable-failed-tool-calls

- [x] 1. Preserve detailed error messages in `crates/grow-runtime/src/controller.rs::extract_tool_error_text` and `crates/codegen/pager/src/stream/tracker.rs` (unwrapping Solaris JSON error receipts across all tool call kinds).
- [x] 2. Update `is_foldable()` and expanded error rendering across `read.rs`, `list_dir.rs`, `search.rs`, `web_fetch.rs`, `search_tool.rs`, `execute.rs`, and `edit.rs` under `crates/codegen/pager/src/scrollback/blocks/tool/`.
- [x] 3. Update `crates/codegen/pager/src/views/block_viewer.rs` (`for_edit`, `for_web_fetch`, `for_integration_search`) so Enter/detail viewer also displays error reasons on failed tool calls.
- [x] 4. Add regression tests covering live/replay error unwrapping, foldability + inline expansion across all failed tool block variants, and detail viewer display; run full tests + `openspec validate`, write `verification.md`, archive, and rebuild `target/release/grow`.
