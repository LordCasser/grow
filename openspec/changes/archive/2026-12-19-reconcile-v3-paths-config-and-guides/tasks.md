## 1. Runtime & TUI Fixes (Tier 1)

- [x] 1.1 Remove retired `commands/` directory discovery and trust-detection remnants from `crates/grow-runtime/src/presets.rs`, `crates/grow-runtime/src/trust.rs`, `crates/codegen/tools/src/implementations/skills/discovery.rs`, and `crates/codegen/pager/src/app/root/effects/mod.rs`, adding regression tests confirming `commands/` is ignored.
- [x] 1.2 Format user config source path dynamically (`~/.grow/config.toml` vs `$GROW_HOME/config.toml`) in `crates/grow-runtime/src/config.rs` (`run_mcp_doctor`) and add unit tests.
- [x] 1.3 Update `/docs` subtitles in `crates/codegen/pager/src/docs.rs` and `/tutorial` topic blurb in `crates/codegen/pager/src/tutorial_docs.rs` to replace retired `pager.toml` and `memory` references.

## 2. Config Example & Embedded Documentation Alignment (Tier 2)

- [x] 2.1 Rewrite `config.example.toml` for Grow 3.x (`[cli]`, `[ui]`, `[pager.*]`, `[models]`, `[provider.*]`, `[retry]`, `[recall]`, `[agent]`, `[subagents]`, `[goal]`, `[toolset]`, `[web_fetch]`, `[lsp]`, `[sandbox]`, `[permissions]`, `[mcp]`, `[mcp_servers.*]`, `[skills]`, `[hooks]`, `[dashboard]`, `[folder_trust]`) and add a `RuntimeConfig::from_toml` regression test against `config.example.toml`.
- [x] 2.2 Reconcile embedded tutorial topics (`crates/codegen/pager/docs/tutorial/01..09*.md`) with v3 `[permissions]`, `/extensions`, `/dashboard`, Goal mode, and timeline-only `/rewind` within the 50-line topic budget.
- [x] 2.3 Reconcile embedded user guides (`crates/codegen/pager/docs/user-guide/*.md`) with `GrowPaths`, unified `config.toml` (`[pager.*]`, `[permissions]`, `[web_fetch]`, `[retry]`, `[recall]`, `[cli].crash_handler`, `[models].classifier`), Solaris `v2.0.1` conversation/session/tool contracts, and timeline-only `/rewind`.

## 3. Source Doc-Comment Cleanup & Verification (Tier 3)

- [x] 3.1 Clean stale v2 path and config filename doc comments across `grow-runtime`, `tools`, `diagnostics`, `sandbox`, `update`, `pager-render`, and `pager`.
- [x] 3.2 Validate OpenSpec change strictly and pass all affected Rust and Python test suites.
