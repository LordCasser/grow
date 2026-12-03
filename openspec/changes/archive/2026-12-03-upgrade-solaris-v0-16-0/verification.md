# Verification: upgrade-solaris-v0-16-0

## Implemented Changes
- **`Cargo.lock`**: Refreshed lockfile to `solaris-agent 0.16.0` (decoupled L2 `sse`/`usage`/`wire` streaming, tolerant third-party relay SSE decoding, unified `refusal`, and closed 16-enum `invalid-stream` `{ reason }` diagnostics).
- **`crates/grow-runtime/src/controller.rs`**:
  - Extended `format_runtime_error_details` to extract Solaris `v0.16.0` `details.reason` alongside existing structured fields.
  - Added unit assertions for `invalid-stream` `{ reason: "conflicting-tool-identity" }` and `model-error` `{ upstream: { type: "refusal" } }`, plus end-to-end test `solaris_v0_16_invalid_stream_reason_propagates_to_turn_failed_event` verifying real Solaris `v0.16.0` `empty-tool-stop` propagation into `RuntimeEvent::TurnFailed`.
- **`crates/codegen/pager/src/app/runtime_handler.rs`**:
  - Added readable fallback explanations in `format_turn_failed_detail` for bare `"invalid-stream"` and `"model-error"` while preserving structured `[invalid-stream] <reason>` and `[model-error] refusal`.
- **Developer Docs**: Updated `docs/development.md`, `docs/architecture/README.md`, `crates/grow-runtime/README.md`, and `crates/grow-runtime/src/controller.rs` to reference `solaris-agent v0.16.0`.

## Verification Commands & Results
1. `cargo test -p grow-runtime --quiet`: **101 passed** (unit) + **20 passed** (`e2e_runtime`).
2. `cargo test -p pager --lib -- --test-threads=1 --quiet`: **6686 passed**, 0 failed, 7 ignored.
3. `cargo test -p pager-minimal --lib -- --test-threads=1 --quiet`: **105 passed**, 0 failed.
4. `cargo check -p cli --bin grow`: **passed** (0 errors, 0 warnings).
5. `openspec validate --all --strict --no-interactive`: **19/19 passed**.
