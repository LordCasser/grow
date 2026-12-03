# Design: Stage 2A — `GrowPaths` and Brand-Neutral `$GROW_HOME` Layout

## 1. Pure-Value `GrowPaths` (`crates/codegen/config/src/paths.rs`)

- Define `#[derive(Clone, Debug, PartialEq, Eq)] pub struct GrowPaths { root: PathBuf }`:
  - `canonicalize_root(path: PathBuf) -> PathBuf`: runs `dunce::canonicalize` when `path` exists; otherwise canonicalizes the deepest existing ancestor and re-appends the remaining relative segments so macOS `/var` → `/private/var` and Windows verbatim prefixes stay consistent even before directory creation.
  - `GrowPaths::from_root(root: impl Into<PathBuf>) -> Self`: pure constructor, zero filesystem writes.
  - `GrowPaths::resolve() -> Option<Self>`: checks non-empty `$GROW_HOME`, else `std::env::home_dir()?.join(".grow")`, canonicalized once, zero filesystem writes.
  - `GrowPaths::resolve_or_default() -> Self`: falls back to `PathBuf::from(".grow")` if neither env var nor home dir resolves.
  - `GrowPaths::ensure_layout(&self) -> io::Result<()>`: creates core runtime buckets (`state/sessions`, `state/session-files`, `state/worktrees/sessions`, `state/worktrees/pool`, `state/drafts`, `cache`, `logs`, `bin`) explicitly at CLI startup before sandbox application (never invoked by read-only subcommands like `grow doctor` or `grow du`).
  - Typed accessors eliminate raw `.join(...)` literals across crates.
- Keep `config::grow_home()` / `config::user_grow_home()` / `config::grow_paths()` as lightweight convenience helpers backed by `GrowPaths::resolve()` without creating directories on read-only resolution.

## 2. Engine Volume Purity (`state/sessions/` vs `state/session-files/<sid>/`)

- `grow_storage_options()` configures `StorageLayout::PerSessionDir`, `StorageLockScope::Session`, and `.with_sessions_dir("")`.
- `AgentServerOptions::new(paths.sessions_dir(), ...)` points strictly at `$GROW_HOME/state/sessions/`.
- Every Grow host/tool per-session artifact moves to `paths.session_files_dir(session_id)` (`$GROW_HOME/state/session-files/<sid>/`):
  - `meta.json` (replaces `grow-session.json` inside engine dir; will be retired once upstream `update_metadata` lands)
  - `file-baselines/` (will be replaced by shadow git in Stage 4)
  - `resources.json` (so `SessionFolder` automatically places `terminal/`, `mcp/`, `web_fetch/`, `monitor`, numbered media blobs inside `state/session-files/<sid>/`)
  - `local-bash-<uuid>.log`
  - `workflow-scratch/`
  - `images/` and `mermaid/` (via `client_support::session::session_dir`)
- `delete_session_via_server` calls `server.delete_session(session_id)` on the pure engine volume and independently removes `state/session-files/<sid>/`.
- `fork_session` copies `file-baselines/` between `state/session-files/<parent>/` and `state/session-files/<child>/`.

## 3. Retiring Redundant & Legacy Entities

- **`active_sessions`**: Delete `crates/grow-runtime/src/active_sessions.rs` and all register/unregister/collect_crashed calls. `SessionListEntry.active_in_other_terminal` is removed (or always `false` if UI field stays; remove cleanly from `SessionListEntry` and TUI callers where unused, keeping engine `409 session-already-open` as the sole lock authority).
- **Built-in workflows in memory**: Delete `ensure_builtin_workflows` disk writes in `grow-runtime/src/presets.rs`. Seed `by_name` in `discover_workflows` with built-in `deep-research` (scope `"builtin"`, virtual path `"builtin://deep-research.rhai"`), overridden cleanly by user `$GROW_HOME/workflows/` and project `<cwd>/.grow/workflows/`.
- **Agent & Skill root unification**: `agent/src/resource_roots.rs` resolves via `config::user_grow_home()` so `$GROW_HOME` is always honored; drop `commands/` legacy skill directory scanning.
- **Worktrees**: `fast-worktree` depends on `config` (`GrowPaths`) and stores session worktrees in `state/worktrees/sessions/`, pool worktrees in `state/worktrees/pool/`, and DB in `state/worktrees.db`, removing `fast_worktree::db::resolve_grow_home`.
- **Fixed-name bwrap placeholders**: Replace `bwrap_blocked_placeholder` PID-suffixed root files with fixed `cache/bwrap-deny-file` and `cache/bwrap-deny-dir` (idempotent mode `0o000`, never leaking files per PID).
- **Updater cleanup**: Move versioned release binaries to `bin/releases/` (linked from `bin/grow` via relative symlink so deleting `cache/` never breaks `bin/grow`), completions to `cache/completions/`, version cache to `cache/version.json`; remove `models_cache.json` and `bin/agent` dual-symlink logic.
