# Design: fix-ci-test-determinism

- `crates/codegen/tools/src/implementations/skills/skill.rs`: compute `repeats = MAX_SKILL_BODY_FILE_BYTES / ("[]()".len() + skill_dir.join("a").display().to_string().len()) + 1_000` so the link-amplification test triggers the 1 MiB cap deterministically on any OS temp directory path length while staying well below 1 MiB raw on disk.
- `crates/codegen/pager/src/views/modal_window.rs`: gate `static EMBEDDED: AtomicBool` under `#[cfg(not(test))]` and provide `thread_local! { static EMBEDDED: Cell<bool> }` under `#[cfg(test)]`, eliminating cross-thread global state races across parallel unit tests with zero production behavioral change.
