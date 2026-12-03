# Proposal: Unify `GrowPaths` and Reorganize `$GROW_HOME` Layout (Stage 2A)

## Why

`$GROW_HOME` currently flattens 28+ files and directories of mixed ownership, trust level, and lifecycle into one root, has 6 divergent `grow_home()` resolvers (including `agent/src/resource_roots.rs` ignoring `$GROW_HOME` entirely), leaks Grow host/tool files (`grow-session.json`, `file-baselines/`, `resources.json`, `terminal/`, `mcp/`, `web_fetch/`, `images/`, `mermaid/`, `workflow-scratch/`, `local-bash-*.log`) into the engine-owned session volume, dumps built-in workflows and leaked bwrap PID placeholders into user-facing directories, and retains obsolete v2 path helpers and `active_sessions.json`.

Without backward-compatibility baggage and without exposing internal engine brand names in `$GROW_HOME`, we can cleanly separate user-authored config/extensions, high-trust executables, durable machine state (with a 100% pure engine session volume), rebuildable caches, and unified diagnostics under one pure-value `GrowPaths` contract — completely independent of upstream SDK `update_metadata` evolution.

## What Changes

- **Single pure-value `GrowPaths` contract (`config`)**: Canonicalizes root once (`dunce::canonicalize` on root or existing ancestor), performs zero implicit `create_dir_all` during resolution, provides explicit `ensure_layout()` for startup before sandbox application, and replaces all duplicated resolvers (`fast-worktree`, `du_cmd`, `agent/resource_roots.rs`).
- **Brand-neutral, tiered `$GROW_HOME` layout**:
  - Root user files & project-symmetrical extensions: `config.toml`, `trust.toml` (renamed from `trusted_folders.toml`), `AGENTS.md`, `agents/`, `skills/`, `hooks/`, `workflows/` (user-only; built-in workflows loaded strictly in memory), `rules/`, `logo/`.
  - High-trust executables: `bin/grow`, `bin/vendor/` (moved from root `vendor/`; legacy `bin/agent` symlink removed), `bin/releases/` (versioned updater release binaries linked from `bin/grow`, kept out of `cache/` so clearing `cache/` never dangles `bin/grow`).
  - Durable machine state (`state/`): pure engine volume `state/sessions/` (`sessions_dir = ""`, zero host files), separated host/tool files `state/session-files/<sid>/`, `state/worktrees/{sessions,pool}/` + `state/worktrees.db`, `state/drafts/`, `state/last-copy.txt`, `state/slash-mru.json`.
  - Rebuildable cache (`cache/`): `cache/completions/`, `cache/version.json`, `cache/docs/`, and fixed-name idempotent `cache/bwrap-deny-{file,dir}` placeholders (no PID suffix leaks).
  - Unified logs (`logs/`): `logs/unified.jsonl`, `logs/hooks.log`, `logs/debug/`, `logs/traces/`, `logs/memtrace/`, `logs/crash/`, `logs/sandbox-events.jsonl`.
- **Dead-code & redundant entity removal**: Delete `active_sessions.rs` (relying on engine `409`), delete v2 CWD session path encoders (`encode_cwd_dirname`/`decode_cwd_from_dirname`/`sessions_cwd_dir`), delete `models_cache.json` stub, delete `_skills` trace exclusion, delete `commands/` legacy skill directory alias, and stop writing built-in `deep-research.rhai` to disk.

## Impact

- Modified crates: `config`, `agent`, `tools`, `fast-worktree`, `sandbox`, `diagnostics`, `update`, `client-support`, `grow-runtime`, `pager-render`, `pager`, `cli`.
- Updated specs: `configuration-rules`, `client-surfaces`.
- Zero upstream `solaris-agent` changes required; engine volume purity is achieved immediately so later upstream `update_metadata` only retires `state/session-files/<sid>/meta.json`.
