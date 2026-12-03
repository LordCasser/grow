# Tasks: upgrade-solaris-v0-16-0

- [x] 1. Update `format_runtime_error_details` in `crates/grow-runtime/src/controller.rs` to extract Solaris `v0.16.0` `details.reason` and add bare `invalid-stream` / `model-error` fallback explanations in `crates/codegen/pager/src/app/runtime_handler.rs`.
- [x] 2. Update developer documentation (`docs/development.md`, `docs/architecture/README.md`, `crates/grow-runtime/README.md`) and header comments for `solaris-agent v0.16.0`.
- [x] 3. Add unit and E2E regression tests covering `invalid-stream` `{ reason }` propagation through Solaris `v0.16.0`, `model-error` `refusal`, and bare fallback formatting; refresh `Cargo.lock` and run full verification (`grow-runtime`, `pager`, `pager-minimal`, `cli`, `openspec validate`).
- [x] 4. Write `verification.md`, archive change, and rebuild `target/release/grow`.
