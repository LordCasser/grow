# Proposal: fix-ci-test-determinism

## Why

Two unit-test determinism defects surfaced on Ubuntu Linux CI during `v3.0.1` validation:
1. `resolve_skill_internal_links_security_edges_curdir_percent_control_and_bounds` hardcoded `"[](a)".repeat(30_000)` assuming macOS's ~78-byte `/var/folders/...` temp path; on Ubuntu Linux `/tmp/.tmpXXXXXX` (~25 bytes), expansion produced ~930 KB (< 1 MiB) and failed the 1 MiB cap assertion.
2. `modal_window::EMBEDDED` was a process-global `AtomicBool` in unit tests; three `#[serial]` tests toggling `set_embedded(true)` raced parallel non-serial rendering tests (such as `floating_modal_uses_rounded_border_and_dims_backdrop`).

Because neither change alters production behavior or public contracts, `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Compute the `link_bomb` repeat count dynamically from `MAX_SKILL_BODY_FILE_BYTES` and `skill_dir.join("a")` path length in `crates/codegen/tools/src/implementations/skills/skill.rs`, asserting raw length `< MAX_SKILL_BODY_FILE_BYTES` and amplification rejection.
- Isolate `modal_window::EMBEDDED` via `thread_local! { Cell<bool> }` under `#[cfg(test)]` (leaving production `#[cfg(not(test))]` `AtomicBool` unchanged), add a `Drop` reset guard to `embedded_fills_area_without_centering`, and add a cross-thread isolation regression test.
