## Tasks

### 1. Pure-Value `GrowPaths` & Legacy Path Removal (`config`, `tools`, `agent`, `fast-worktree`)
- [x] 1.1 Implement pure-value `GrowPaths` with canonicalized root resolution, `ensure_layout()`, and typed accessors in `crates/codegen/config/src/paths.rs`; remove v2 `encode_cwd_dirname`, `decode_cwd_from_dirname`, `sessions_cwd_dir` from `config` and `tools/src/util/grow_home.rs`.
- [x] 1.2 Fix `crates/codegen/agent/src/resource_roots.rs` and `agent/src/prompt/skills.rs` to resolve user roots from `config::user_grow_home()` (honoring `$GROW_HOME`), and remove legacy `commands/` skill directory discovery.
- [x] 1.3 Wire `fast-worktree` and `grow-runtime/src/worktree.rs` to `config::GrowPaths` (`state/worktrees/sessions/`, `state/worktrees/pool/`, `state/worktrees.db`) and delete duplicated `fast_worktree::db::resolve_grow_home`.

### 2. Engine Volume Purity, In-Memory Built-In Workflows & `active_sessions` Removal (`grow-runtime`, `client-support`)
- [x] 2.1 Point Solaris `AgentServerOptions` to `GrowPaths::sessions_dir()` (`state/sessions/`) with `sessions_dir = ""`, relocate all Grow per-session host/tool files (`meta.json`, `file-baselines/`, `resources.json`, `terminal/`, `mcp/`, `web_fetch/`, `images/`, `mermaid/`, `workflow-scratch/`, `local-bash-*.log`) to `state/session-files/<sid>/`, update `client-support::session::session_dir`, and remove `_skills` trace exclusion.
- [x] 2.2 Delete `crates/grow-runtime/src/active_sessions.rs` and remove all `active_sessions` callers across `grow-runtime`, `pager`, and `cli`.
- [x] 2.3 Serve built-in `deep-research.rhai` strictly in memory in `grow-runtime/src/presets.rs` (remove `ensure_builtin_workflows` disk materialization) and rename `trusted_folders.toml` to `trust.toml` in `grow-runtime/src/trust.rs`.

### 3. Relocate Executables, State, Cache & Logs (`tools`, `sandbox`, `diagnostics`, `update`, `pager-render`, `pager`, `cli`)
- [x] 3.1 Move `vendor/` → `bin/vendor/` (`tools`), `downloads/` → `bin/releases/`, `completions/` + `version.json` → `cache/` and drop `bin/agent` & `models_cache.json` (`update`), and switch Linux bwrap placeholders to fixed-name `cache/bwrap-deny-{file,dir}` (`sandbox`).
- [x] 3.2 Move `debug/` (`diagnostics`), `sandbox-events.jsonl` (`sandbox`), `traces/` & `memtrace/` & `crash/` (`pager`, `cli`) under `logs/`; move `pager-drafts-v1/` → `state/drafts/`, `last-copy.txt` → `state/last-copy.txt`, `slash-mru.json` → `state/slash-mru.json`, and extracted user-guide docs → `cache/docs/`.
- [x] 3.3 Call `GrowPaths::ensure_layout()` at session startup in `cli/src/main.rs` before sandbox apply (leaving read-only `doctor`/`du` zero-side-effect), and replace `du_cmd::resolve_grow_home` with `GrowPaths::resolve_or_default`.

### 4. Verification & Documentation
- [x] 4.1 Update affected unit/integration tests and developer documentation (`docs/architecture/README.md`, user guides referencing moved paths).
- [x] 4.2 Run full verification suites (`config`, `agent`, `tools`, `fast-worktree`, `sandbox`, `diagnostics`, `update`, `grow-runtime`, `pager-render`, `pager`, `cli`), build `grow`, run live PTY check confirming brand-neutral clean `$GROW_HOME` layout, record results in `verification.md`, and run `openspec validate --all --strict --no-interactive`.
