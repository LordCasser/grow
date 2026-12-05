# Design: upgrade-solaris-v1-0-0

## Scope & Rationale

- `solaris-agent` `v1.0.0` (`tag = "v1.0.0"`, commit `b413739796e06ced76eee15b4910c8e421e1da56`) is a pure GA version promotion over `c893412043979426154c8c23f4864d0142ffc351` (`v0.20.0`) with zero `rust/src/` diffs and unchanged `SESSION_SCHEMA_VERSION = 7`.
- `Cargo.toml` switches to `tag = "v1.0.0"` while `Cargo.lock` pins the exact git commit hash (`b413739796e06ced76eee15b4910c8e421e1da56`) and crate version `1.0.0`.
- `crates/codegen/pager/build.rs` reads `solaris-agent` version directly from `Cargo.lock` and embeds `SOLARIS_CORE_VERSION=1.0.0` automatically with no build script changes.
- CI workflows (`core-regression.yml`, `local-coordination.yml`, `windows-session-storage.yml`, `build-one.yml`) remain compatible without modification (`cargo fetch --locked` and pre-fetched `solaris-agent-*` git db copy work identically with `tag = "v1.0.0"`).
