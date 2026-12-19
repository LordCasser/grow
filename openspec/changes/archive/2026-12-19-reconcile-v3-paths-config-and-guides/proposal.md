# Proposal: Reconcile v3 Paths, Config Schema, and Built-in Guides

## Why

Following the Grow v3 architecture consolidation (`GrowPaths` tiered `$GROW_HOME` layout, single `config.toml` authority, and `solaris-agent` `v2.0.1` Schema v8 upgrade), a full-repository audit surfaced three remaining categories of v2 contract drift:

1. **Runtime, mid-session discovery, trust detection, and CLI/TUI metadata remnants**:
   - `grow_runtime::presets::discover_available_skills_in_home_with_trust`, `tools::implementations::skills::discovery::discover_skills_for_paths`, `pager` bundle skill discovery (`discover_local_skills`), and `grow_runtime::trust::repo_configs_present` still scan or check retired `commands/` subdirectories, diverging from `agent::prompt::skills` (which retired `.grow/commands/` in favor of `skills/<name>/SKILL.md`).
   - `grow_runtime::config::run_mcp_doctor` hardcodes `"~/.grow/config.toml"` as the user config source label even when `GROW_HOME` points to a custom directory.
   - TUI `/docs` (`How-to Guides`) subtitles (`05-configuration.md`, `06-theming.md`) still advertise standalone `pager.toml`, and `/tutorial` topic `08-make-it-yours.md` still advertises retired cross-session `memory`.
2. **`config.example.toml` and embedded `tutorial/*.md` / `user-guide/*.md` contract drift**:
   - `config.example.toml` still documents v2 sections (`[permission]` singular with structured `rules`, `[toolset.web_fetch]`, `[memory]`, `[plugins]`, `[marketplace]`, `[workflows]`, standalone `pager.toml`) while omitting v3 `[permissions]`, `[pager.*]`, `[web_fetch]`, `[retry]`, and `[recall]`.
   - Embedded `docs/tutorial/*.md` and `docs/user-guide/*.md` (extracted to `$GROW_HOME/cache/docs/user-guide/` and read directly by the model via `<grow_client>` to answer user questions about Grow) still reference retired v2 paths (`~/.grow/sessions/<encoded-cwd>/`, `pager.toml`, `sandbox.toml`, `.grow/commands/`, `~/.grow/debug/`, `~/.grow/sandbox-events.jsonl`), retired v2 tables (`[permission]`, `[auto_mode]`, `[diagnostics]`, `[toolset.web_fetch]`), broken guide links (`09-plugins.md`, `13-memory.md`, `15-agent-mode.md`), v2 subagent/task tool names (`spawn_subagent`, `ask_user_question`, `kill_command_or_subagent`), and outdated `/rewind` file-rollback claims.
3. **Stale internal source docstrings**:
   - Internal module and item doc comments across `grow-runtime`, `tools`, `diagnostics`, `sandbox`, `update`, `pager-render`, and `pager` still mention v2 paths (`$GROW_HOME/sessions/`, `pager.toml`, `trusted_folders.toml`, `mcp.json`, `disabled-hooks`, `~/.grow/vendor`, `~/.grow/debug`, `~/.grow/version.json`, `~/.grow/last-copy.txt`, `$GROW_HOME/memtrace/`).

## What Changes

- **Runtime & TUI Alignment**:
  - Remove retired `commands/` directory discovery and trust-check remnants from `grow-runtime/src/presets.rs`, `grow-runtime/src/trust.rs`, `tools/src/implementations/skills/discovery.rs`, and `pager/src/app/root/effects/mod.rs`.
  - Format the user config source path in `grow_runtime::config::run_mcp_doctor` dynamically (`~/.grow/config.toml` when `GROW_HOME` matches default home, `$GROW_HOME/config.toml` when customized).
  - Update `/docs` subtitles in `pager/src/docs.rs` and `/tutorial` topic blurb in `pager/src/tutorial_docs.rs` to reflect `[pager]` in `config.toml` and `AGENTS.md`/skills/themes.
- **Configuration Example & Embedded Guides Alignment**:
  - Rewrite `config.example.toml` for Grow 3.x so every table and key matches `RuntimeConfig` and `RawAppearanceConfig` (`[cli]`, `[ui]`, `[pager.*]`, `[models]`, `[provider.*]`, `[retry]`, `[recall]`, `[agent]`, `[subagents]`, `[goal]`, `[toolset]`, `[web_fetch]`, `[lsp]`, `[sandbox]`, `[permissions]`, `[mcp]`, `[mcp_servers.*]`, `[skills]`, `[hooks]`, `[dashboard]`, `[folder_trust]`).
  - Reconcile `crates/codegen/pager/docs/tutorial/*.md` and `crates/codegen/pager/docs/user-guide/*.md` with v3 `GrowPaths`, unified `config.toml`, `[permissions]` rule matching, Solaris `v2.0.1` tool/session architecture, and timeline-only `/rewind`.
- **Source Doc-Comment Cleanup**:
  - Update stale v2 path/file doc comments across `grow-runtime`, `tools`, `diagnostics`, `sandbox`, `update`, `pager-render`, and `pager`.

## Capabilities

### Modified Capabilities
- `configuration-rules`: Align hot-reload watched paths, tiered `$GROW_HOME` layout description, canonical `skills/`-only discovery, `run_mcp_doctor` user config label, and `config.example.toml` schema contract.
- `client-surfaces`: Align `/docs` and `/tutorial` picker metadata and embedded `user-guide/*.md` / `tutorial/*.md` documentation contracts with Grow v3 runtime behavior.

## Impact

- Code: `crates/grow-runtime/src/{presets.rs,trust.rs,config.rs,lib.rs,controller.rs,live_config.rs}`, `crates/codegen/tools/src/{implementations/skills/discovery.rs,computer/local/embedded_search_tools.rs}`, `crates/codegen/diagnostics/src/debug_log.rs`, `crates/codegen/sandbox/src/logging.rs`, `crates/codegen/update/src/version.rs`, `crates/codegen/pager-render/src/{appearance/mod.rs,clipboard/mod.rs,terminal/mod.rs}`, `crates/codegen/pager/src/{docs.rs,tutorial_docs.rs,memory_trace.rs,app/root/effects/mod.rs,app/agent_view/notices.rs,app/root/dispatch/session/lifecycle.rs,app/root/mod.rs,app/root/event_loop.rs,scrollback/types.rs}`.
- Config & Docs: `config.example.toml`, `crates/codegen/pager/docs/tutorial/*.md`, `crates/codegen/pager/docs/user-guide/*.md`.
