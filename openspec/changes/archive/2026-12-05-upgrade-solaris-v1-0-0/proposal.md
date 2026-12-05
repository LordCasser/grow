# Proposal: upgrade-solaris-v1-0-0

## Why

`LordCasser/solaris-agent` has published its official GA release `v1.0.0` (commit `b413739796e06ced76eee15b4910c8e421e1da56`). Comparing `c893412043979426154c8c23f4864d0142ffc351...v1.0.0` confirms zero `rust/src/` source or Schema v7 changes (only `rust/Cargo.toml` `0.20.0 -> 1.0.0`, `rust/Cargo.lock`, and docs/READMEs). Pinning Grow directly to `tag = "v1.0.0"` aligns the workspace lockfile, embedded Welcome SDK version (`SOLARIS_CORE_VERSION` via `pager/build.rs`), and developer documentation with the GA release. Because no runtime behavior or public contract changes, `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Update `[workspace.dependencies].solaris-agent` in `Cargo.toml` from `rev = "c893412043979426154c8c23f4864d0142ffc351"` to `tag = "v1.0.0"` and refresh `Cargo.lock` (`version = "1.0.0"`, commit `b413739796e06ced76eee15b4910c8e421e1da56`).
- Update current-engine version references (`v0.20.0` -> `v1.0.0`) in `docs/architecture/README.md`, `docs/development.md`, `crates/grow-runtime/README.md`, and `crates/grow-runtime/src/controller.rs`.
- Verify workspace compilation and targeted runtime/pager tests under Rust `1.93.1`.
