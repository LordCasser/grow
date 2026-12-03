# Tasks

- [x] Wire `bash_splitting` into `evaluate_static_rules` in `crates/grow-runtime/src/permission.rs`, normalize `run_terminal_cmd`, remove `web_fetch` from unconfirmed read-only tools, and propagate `non_bypassable` on `GateDisposition::RequireUserApproval`.
- [x] Fix UTF-8 safe truncation and tighten fast-path shell allowlist in `crates/grow-runtime/src/auto_classifier.rs`; add `AUTO_CLASSIFIER_TIMEOUT`, `permission_mode_epoch` downgrade recheck, and `nonBypassable` metadata in `crates/grow-runtime/src/tools.rs`.
- [x] Add `RuntimeEvent::PermissionModeChanged`, stamp `non_bypassable` from `metadata.nonBypassable` in `spawn_interaction_driver`, guard subagent escalation in `resolve_interaction_for` & `build_tool_approval_view`, and sync Pager's status bar on `PermissionModeChanged`.
- [x] Implement `ShadowGitCheckpoints::preview_rewind_to_point`, `RewindScope`, `RuntimeController::preview_rewind_for`, and `RuntimeController::rewind_session_with_mode_for`, and wire `Effect::RewindPreview` & `Effect::RewindExecute` in Pager.
- [x] Guard `apply_isolated_worktree` in `crates/grow-runtime/src/worktree.rs` against `.grow/`/`.git/` protected paths and escaping symlinks, and restore Windows `filesystem_entity_identity` in `crates/grow-runtime/src/trust.rs` + `crates/grow-runtime/Cargo.toml`.
- [x] Add unit tests covering compound bash rules, non-bypassable `rules.ask`/hazards, Auto UTF-8 truncation & downgrade epoch, all 3 `/rewind` modes + preview, and worktree protected-path/symlink rejection.
- [x] Run `cargo test -p grow-runtime --lib`, `cargo test -p pager --lib`, and `openspec validate --all --strict --no-interactive`.
