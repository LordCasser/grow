## Tasks

- [x] Add `LocalQuestionKind::displacement_notice` in `crates/codegen/pager/src/views/question_view.rs` and update `InteractionPrompt::AskUser` handling in `crates/codegen/pager/src/app/runtime_handler.rs` to queue behind active runtime `AskUser` interactions and displace client-local modals while preserving `stashed_prompt` and pushing a lifecycle notice.
- [x] Update `crates/codegen/pager/src/app/root/dispatch/tests/router.rs` to assert v3 concurrent runtime `AskUser` queuing semantics and verify `cargo test -p pager --lib` passes with zero failures and zero skips.
- [x] Migrate `crates/codegen/pager-pty-harness/src/content.rs` and `scripted.rs` so `ContentController::start_with_models` auto-seeds valid v3 `[models]` / `[provider.mock]` configuration from `MockModel` entries and provides non-destructive `append_config`.
- [x] Update PTY E2E helpers and tests that overwrite `$HOME/.grow/config.toml` or rewrite legacy `mock/mock` slugs, rebuild `./target/release/grow`, and verify `pty_e2e_smoke` and `pty_e2e_config_ui` against the rebuilt binary.
- [x] Clean up `openspec/backlog.md` to remove resolved, archived, and obsolete v2 entries while preserving genuinely open/deferred cross-version items.
- [x] Run full verification, record `verification.md`, validate strict OpenSpec (`openspec validate --all --strict --no-interactive`), and archive the change.
