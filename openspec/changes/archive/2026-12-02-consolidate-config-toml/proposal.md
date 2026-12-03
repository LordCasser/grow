# Proposal: Consolidate Configuration into `config.toml` and Machine UI State into `state/ui.json` (Stage 3)

## Why

Grow still splits human-authored configuration across six sibling files (`config.toml`, `pager.toml`, `sandbox.toml`, `mcp.json`, `lsp.json`, `disabled-hooks`), blindly deep-merges trusted project `.grow/config.toml` over user config (allowing a trusted repo to weaken `[sandbox].profile`, erase `[permissions].deny`, or override user-only UI/trust settings), and writes ephemeral machine UI state (`[dashboard]` pinning/reordering, `[hints]` opt-outs) back into human-authored `config.toml` while storing `slash-mru.json` separately.

Without backward-compatibility shims, consolidating every user/project setting into `config.toml` under an explicit per-key layering policy and isolating all machine UI state into `$GROW_HOME/state/ui.json` removes five redundant file formats, closes project-layer privilege escalation gaps, and ensures human `config.toml` is only written by explicit user/config actions.

## What Changes

- **Single `config.toml` authority (zero backward compatibility for legacy split files)**:
  - Fold `pager.toml` into `[pager]` inside `$GROW_HOME/config.toml` (user-only).
  - Fold `sandbox.toml` into `[sandbox.profiles.<name>]` inside `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml` (additive-only from project).
  - Fold `mcp.json` / `.grow/mcp.json` / `.mcp.json` into `[mcp_servers.<name>]` inside `$GROW_HOME/config.toml` and trusted `<cwd>/.grow/config.toml`.
  - Fold `lsp.json` / `.grow/lsp.json` into `[lsp.servers.<name>]` inside `$GROW_HOME/config.toml` and trusted `<cwd>/.grow/config.toml`.
  - Fold `disabled-hooks` into `[hooks].disabled` inside `$GROW_HOME/config.toml` (user-only, updated behind cross-process file lock + atomic write).
- **Explicit per-key project layering policy (`grow-runtime/src/config.rs`)**:
  - Replace blind `deep_merge_toml` with explicit layering: user-only security/UI keys (`sandbox.profile`, `sandbox.auto_allow_bash`, `folder_trust`, `hooks.disabled`, `permissions.mode`, `ui`, `pager`, `dashboard`) are never overridden by project `.grow/config.toml`; `sandbox.profiles.<name>` is additive-only; `permissions.deny` preserves all user deny rules via set union.
- **Unified machine UI state (`$GROW_HOME/state/ui.json`)**:
  - Introduce `config::ui_state` atomic locked JSON store backed by `GrowPaths::ui_state_file()`.
  - Move `slash_mru`, ephemeral `dashboard` state (`grouping`, `pinned`, `reorder`; `[dashboard].enabled` stays in `config.toml`), and `hints` (`project_picker_disabled`, `new_session_worktree`, `fork_worktree`) into `state/ui.json`, retiring `state/slash-mru.json` and eliminating machine UI writes to `config.toml`.

## Impact

- Modified crates: `config`, `sandbox`, `hooks`, `tools`, `grow-runtime`, `pager-render`, `pager`.
- Updated specs: `configuration-rules`, `sandbox-boundary`.
- Developer & user docs updated to reflect single `config.toml` + `state/ui.json`.
