# Design: upgrade-solaris-v0-16-0

## Diagnostics Projection
1. **`crates/grow-runtime/src/controller.rs::format_runtime_error_details`**:
   - Extract `d.get("reason").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())` so Solaris `v0.16.0`'s disjoint `invalid-stream` `{ reason }` branch surfaces directly (e.g. `conflicting-tool-identity`, `malformed-json`, `empty-tool-stop`, `duplicate-tool-id`), while the 2xx non-SSE `{ status, code? }` branch continues formatting as `HTTP 200, <code>`.
   - `model-error` `{ upstream: { type: "refusal" } }` already flows through `upstream.type` as `refusal`.
2. **`crates/codegen/pager/src/app/runtime_handler.rs::format_turn_failed_detail`**:
   - Add readable fallback explanations for bare `"invalid-stream"` (`"Upstream returned an invalid model stream"`) and `"model-error"` (`"Model provider returned an error"`) when no structured detail is attached, while rendering `[invalid-stream] <reason>` / `[model-error] refusal` verbatim when details are present.
3. **Lockfile & Documentation**:
   - Refresh `Cargo.lock` to `solaris-agent 0.16.0`.
   - Sync version notes in `docs/development.md`, `docs/architecture/README.md`, `crates/grow-runtime/README.md`, and `crates/grow-runtime/src/controller.rs`.
