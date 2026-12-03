# Change: clean-pager-v2-dead-code-and-e2e-runtime-tests

## Why

After Grow v3 removed the V2 ACP server, leader daemon, and `updates.jsonl` replay architecture, `pager` and `pager-render` retained ~60 compiler warnings driven by dead V2 client-server/reload helpers (`apply_goal_update`, `project_ui_notice`, `apply_models_state_update`, `wait_for_exit_not_supported`, `advance_reconnect_cursor`, `apply_child_todo_plan`, unreachable `#[non_exhaustive]` ACP match arms, deprecated `Atomic::fetch_update`, and test-only helpers compiled unconditionally). Meanwhile, `crates/grow-runtime/tests/e2e_solaris_runtime.rs` still referenced the removed `OverrideScopeKind::SessionMemory` variant, breaking `cargo test -p grow-runtime`.

This is a strictly behavior-preserving dead-code/warning cleanup and integration-test alignment change; `.openspec.yaml` sets `skip_specs: true`.

## What Changes

- Remove dead V2 helpers, unused imports, unread fields, unreachable external-ACP match arms, and obsolete V2 comments across `crates/codegen/pager/` and `crates/codegen/pager-render/`, and replace deprecated `Atomic::fetch_update` with `try_update` to achieve zero warnings in both crates.
- Gate test-only helper methods/fixtures behind `#[cfg(test)]` where tests remain active, and delete completely orphaned V2 modules (`app/agent_view/goal.rs`) and unused helpers.
- Rename `crates/grow-runtime/tests/e2e_solaris_runtime.rs` to `crates/grow-runtime/tests/e2e_runtime.rs` and align its 5 stale `OverrideScopeKind::SessionMemory` assertions with the archived durable `OverrideScopeKind::Session` contract so `cargo test -p grow-runtime` passes cleanly end-to-end.

## Impact

- Affected specs: None (`skip_specs: true`, pure dead-code cleanup & test alignment).
- Affected code: `crates/codegen/pager-render/src/prompt_images.rs`, `crates/codegen/pager/src/`, `crates/grow-runtime/tests/e2e_runtime.rs`
