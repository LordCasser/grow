## Why

Closing the remaining Grow v3 items tracked in `openspec/backlog.md`:
1. `runtime_handler.rs` currently queues an incoming Solaris `InteractionPrompt::AskUser` behind ANY open `question_view`, even client-local modals (`/fork`, `/new`, etc.) that hold no runtime sender, breaking local-modal displacement and leaving two `pager --lib` tests failing.
2. `pager-pty-harness` (`ContentController::start_with_models`) does not auto-seed a v3 `[models]` / `[provider.mock]` `config.toml`, and several PTY E2E helpers overwrite `$HOME/.grow/config.toml`, causing PTY tests to stall at the v3 BYOK onboarding gate.
3. `openspec/backlog.md` still lists already-archived 2026-12-01 items, the already-resolved macOS `fast-worktree` metadata test, and obsolete v2 entries.

## What Changes

- Distinguish client-local modals (`QuestionViewState.local_kind.is_some()`) from active runtime `AskUser` interactions (`local_kind.is_none()`) in `runtime_handler.rs`: queue concurrent runtime `AskUser` interactions without pushing a notice, and displace client-local modals while preserving `stashed_prompt` and recording a lifecycle notice.
- Align `app::root::dispatch::tests::router` with the v3 concurrent runtime `AskUser` queuing contract while keeping `fork.rs` local-modal displacement green.
- Migrate `pager-pty-harness` (`ContentController`) to auto-seed v3 `$HOME/.grow/config.toml` from its `MockModel` definitions (including per-model `api_backend` and TOML-safe quoted model slugs) and expose non-destructive `append_config` for test helpers and scripted scenarios.
- Update PTY E2E helpers and smoke/config suites to preserve seeded mock provider configuration and eliminate obsolete v2 overrides.
- Prune resolved, archived, and obsolete v2 entries from `openspec/backlog.md`, retaining only genuinely open cross-version items.

## Impact

- `crates/codegen/pager/src/views/question_view.rs`
- `crates/codegen/pager/src/app/runtime_handler.rs`
- `crates/codegen/pager/src/app/root/dispatch/tests/router.rs`
- `crates/codegen/pager-pty-harness/src/content.rs`
- `crates/codegen/pager-pty-harness/src/scripted.rs`
- `crates/codegen/pager/tests/pty_e2e/**`
- `openspec/backlog.md`
- `openspec/specs/client-surfaces/spec.md` (via delta spec)
