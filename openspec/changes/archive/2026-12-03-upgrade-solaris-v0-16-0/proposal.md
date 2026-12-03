# Proposal: upgrade-solaris-v0-16-0

## Why
`solaris-agent` has upgraded to `v0.16.0`, introducing a decoupled L2 streaming architecture (`sse`/`usage`/`wire`), tolerant third-party relay/gateway SSE decoding across all three protocols, unified `"refusal"` mapping (`model-error` with `{ upstream: { type: "refusal" } }`), and a closed 16-enum `invalid-stream` diagnostic branch (`details.reason` disjoint from 2xx non-SSE `{ status, code? }`). Grow's `format_runtime_error_details` currently omits `details.reason`, losing `v0.16.0` SSE/L2 validation diagnostics in `TurnFailed` and `AttemptRetry` notices, and `Cargo.lock` / developer documentation still reference `v0.15.0`.

## What Changes
- Lock Grow workspace onto `solaris-agent v0.16.0` (`Cargo.lock`) and verify all Grow runtime, E2E, and custom-protocol tests against `v0.16.0` strict stream validation.
- Extend `crates/grow-runtime/src/controller.rs::format_runtime_error_details` to extract Solaris `v0.16.0` `details.reason` (the closed 16-enum `invalid-stream` diagnostic reason) alongside existing structured fields, and extend `crates/codegen/pager/src/app/runtime_handler.rs::format_turn_failed_detail` with readable fallback descriptions for bare `invalid-stream` and `model-error`.
- Add unit and end-to-end Solaris `v0.16.0` diagnostic propagation tests (`invalid-stream` `{ reason }` + `model-error` `refusal`).
- Update developer documentation (`docs/development.md`, `docs/architecture/README.md`, `crates/grow-runtime/README.md`) to reflect `solaris-agent v0.16.0`.
