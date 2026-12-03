# Proposal: Harden Permissions, Auto Classifier, Rewind Modes, and Trust Boundaries

## Why

Live reproduction against Grow v3.0 exposed five P0 security, crash, and data-loss regressions relative to Grow 1.0–2.6.20:
1. Compound shell commands (`echo SAFE && touch PWNED`) bypass scoped `allow` wildcards because `bash_splitting.rs` is not wired into `permission.rs`.
2. Pager's `AlwaysApprove` fast path auto-approves explicit `rules.ask` and command-argument hazards (`rg --pre`, `rg --hostname-bin`, `git -c`, `find -exec`) because `non_bypassable` is only set for `protectedEdit`; subagent prompts also expose root-escalating approval options.
3. Auto-mode classifier panics (`SIGABRT`) on multi-byte UTF-8 tool arguments >4,000 bytes, has no probe timeout or mode-downgrade recheck, and overly broad shell fast-paths.
4. `/rewind` ignores `RewindMode` (wiping workspace files even when `ConversationOnly` is chosen) and `RewindPreview` always reports empty file lists.
5. `worktree_land(apply)` lacks `.grow/` protected-path and symlink-escape checks, and Windows folder trust always fails closed as `Unsupported`.

## What Changes

- Wire tree-sitter command splitting into static shell permission evaluation (`deny`/`ask` match any segment; scoped `allow` requires every segment to match with no unsafe redirections/substitutions) and remove `web_fetch` from unconfirmed read-only tools.
- Mark explicit `rules.ask` and command-argument hazards `non_bypassable`, block subagent approval prompts from escalating root permission mode/edits, and emit `PermissionModeChanged` when root mode switches via approval.
- Fix UTF-8 char-boundary truncation, tighten Auto fast-path shell allowlist, and add probe timeout + `permission_mode_epoch` downgrade recheck.
- Implement `RewindScope` (`All`, `ConversationOnly`, `FilesOnly`) and `ShadowGitCheckpoints::preview_rewind_to_point`, wiring real preview file lists and mode-scoped execution in `grow-runtime` and Pager.
- Guard `worktree_land(apply)` against `.grow/` protected paths and escaping symlinks, and restore Windows `GetFileInformationByHandle` folder-trust identity.

## Impact

- Affected specs: `tool-authorization`, `session-timeline`, `configuration-rules`
- Affected crates: `grow-runtime`, `pager`
