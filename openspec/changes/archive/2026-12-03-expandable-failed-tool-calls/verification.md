# Verification: expandable-failed-tool-calls

## Implemented Changes
- **`crates/grow-runtime/src/controller.rs`**: Updated `extract_tool_error_text` to inspect `/error/details/message`, `/error/message`, `/error/details/reason`, `/error/details/error` before falling back to `errorCode`.
- **`crates/codegen/pager/src/stream/tracker.rs`**: Added `unwrap_error_message` and `extract_tool_failure_message` to unwrap Solaris JSON error receipts (`{"error":{"code":...,"message":...}}`) and preserve concrete failure reasons across `Read`, `ListDir`, `Search`, `WebFetch`, `IntegrationSearch`, `Edit` (`extract_edit_error`), `Execute`, `UseTool`, `LSP`, `Skill`, and `Other`.
- **`crates/codegen/pager/src/scrollback/blocks/tool/{read,list_dir,search,web_fetch,search_tool,execute,edit}.rs`**:
  - Enabled `is_foldable() == true` when `self.error.is_some()` on `Read`, `ListDir`, `Search`, `WebFetch`, and `IntegrationSearch` (matching `Execute`, `Edit`, `UseTool`, `Other`, `Skill`).
  - Rendered wrapped, selectable error text via `render_structured_error_lines` in expanded mode across all variants (and fixed empty-output `Execute` error display where `output == Some("")`).
- **`crates/codegen/pager/src/views/block_viewer.rs`**: Added error display support for error-only `Edit` (`for_edit`), `WebFetch` (`for_web_fetch`), and `IntegrationSearch` (`for_integration_search`).

## Verification Commands & Results
1. `cargo test -p grow-runtime --quiet`: **100 passed** (unit) + **20 passed** (`e2e_runtime`).
2. `cargo test -p pager --lib --quiet`: **6686 passed**, 0 failed, 7 ignored (0 Rust warnings; includes new 8-variant `failed_tool_calls_unwrap_errors_are_foldable_and_open_in_viewer`).
3. `cargo test -p pager-minimal --lib -- --test-threads=1 --quiet`: **105 passed**, 0 failed.
4. `openspec validate --all --strict --no-interactive`: **19/19 passed**.
