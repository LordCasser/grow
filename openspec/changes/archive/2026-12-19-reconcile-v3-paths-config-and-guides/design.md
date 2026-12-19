# Design: Reconcile v3 Paths, Config Schema, and Built-in Guides

## Context

Grow v3 unified all user and project configuration into `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml`, introduced `config::GrowPaths` (`bin/`, `state/`, `cache/`, `logs/`), retired `.grow/commands/` and cross-session `[memory]`/`[plugins]`/`[workflows]`, and adopted `solaris-agent` `v2.0.1` (`state/sessions/<sid>/journal.jsonl`, `conversation_*` subagent primitives, 3-mode deterministic `recall_context`, `[retry]`, and `[recall]`).

Because Grow extracts `crates/codegen/pager/docs/user-guide/*.md` to `$GROW_HOME/cache/docs/user-guide/` and instructs the assistant via `<grow_client>` to read those files when answering questions about Grow itself, stale v2 table names (`[permission]`, `[toolset.web_fetch]`, `[auto_mode]`, `pager.toml`) or retired paths (`~/.grow/sessions/<encoded-cwd>/`, `.grow/commands/`) directly cause the assistant and users to author non-functional configurations.

## Goals / Non-Goals

**Goals:**
- Ensure every skill discovery path (startup, runtime catalog, mid-session path walk, TUI bundle status, and folder-trust repository detection) consistently scans `skills/` only and ignores retired `commands/` directories.
- Ensure `run_mcp_doctor` displays `$GROW_HOME/config.toml` when `GROW_HOME` overrides the default `~/.grow` directory.
- Ensure `config.example.toml` is valid TOML that parses cleanly through `RuntimeConfig::from_toml` and documents only real v3 tables and keys.
- Ensure all `/docs` (`USER_GUIDE`) and `/tutorial` (`TUTORIAL_TOPICS`) metadata and Markdown files accurately reflect Grow v3 paths, config schema, CLI flags, Solaris `v2.0.1` tools, and `/rewind` timeline semantics while passing all bite-size and section-count tests.
- Clean stale v2 path references in internal Rust doc comments without touching unrelated legacy PTY test fixtures.

**Non-Goals:**
- No changes to `solaris-agent` SDK or session volume wire format.
- No changes to `RuntimeConfig` parsing semantics or `GrowPaths` directory layout.
- Keep defensive `[permission]` key detection inside `trust::repo_configs_present` so a repository containing legacy `[permission]` rules still triggers Folder Trust rather than silently bypassing trust checks.

## Decisions

1. **Retire `find_command_paths` across runtime, dynamic discovery, and pager bundle scan**:
   - `agent::prompt::skills` already retired `.grow/commands/` (enforced by `commands_directory_is_retired_and_not_loaded`). Removing `grow_home.join("commands")` from `grow_runtime::presets`, `.chain(find_command_paths(...))` from `discover_skills_for_paths` and `pager::app::root::effects::discover_local_skills`, and `.grow/commands` existence checks from `trust::repo_configs_present` eliminates the remaining split-brain behavior.
2. **Dynamic user config path formatting in `run_mcp_doctor`**:
   - Compute `user_cfg_display` by comparing `config::grow_home()` against `config::default_grow_home()`: emit `"~/.grow/config.toml"` for the default home and `"$GROW_HOME/config.toml"` when customized (matching `pager_render::util::display_user_grow_path`). Extract a pure helper `user_config_display_label_for(grow_home, default_home)` for deterministic unit testing without mutating process environment variables.
3. **Validated `config.example.toml` contract**:
   - Add a unit test in `grow-runtime/src/config.rs` that parses the repository's root `config.example.toml` via `RuntimeConfig::from_toml` so `config.example.toml` can never again drift into invalid `[retry]`/`[recall]` keys or unparseable TOML.
4. **Preserve tutorial bite-size invariants**:
   - `tutorial_docs::tests::topics_stay_bite_size` enforces `<= 50` lines per tutorial topic and non-empty body/title/blurb alignment. All edits to `docs/tutorial/01..09*.md` remain concise and under 50 lines.
