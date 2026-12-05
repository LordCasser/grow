# Tasks: fix-ci-test-determinism

- [x] 1. Fix path-length-dependent `link_bomb` repeat count in `crates/codegen/tools/src/implementations/skills/skill.rs`
- [x] 2. Isolate `modal_window::EMBEDDED` per thread under `#[cfg(test)]` with `Drop` reset guard and cross-thread regression test in `crates/codegen/pager/src/views/modal_window.rs`
- [x] 3. Verify `tools` and `pager` unit tests + `cargo check -p pager` (non-test build) under Rust `1.93.1`, archive OpenSpec change, re-tag `v3.0.1`, validate, push, and re-dispatch `release.yml`
