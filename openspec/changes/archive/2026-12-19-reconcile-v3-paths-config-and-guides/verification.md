# Verification Report — `reconcile-v3-paths-config-and-guides`

## 1. Tier 1: Runtime, Skill Discovery, Trust Detection & TUI Metadata
- **Retired `commands/` scanning removed across all production paths**:
  - `crates/grow-runtime/src/presets.rs`: removed `grow_home.join("commands")` from `discover_available_skills_in_home_with_trust`; extended `untrusted_workspace_excludes_project_skills_until_trusted` to verify `$GROW_HOME/commands/*.md` and `.grow/commands/*.md` are never loaded.
  - `crates/grow-runtime/src/trust.rs`: removed `.grow/commands` checks from `repo_configs_present`; added regression assertion confirming a lone `.grow/commands/legacy.md` does not trigger a workspace trust prompt.
  - `crates/codegen/tools/src/implementations/skills/discovery.rs` and `crates/codegen/pager/src/app/root/effects/mod.rs`: removed `find_command_paths` / `scan_md_files` and `.chain(find_command_paths(...))` from mid-session and local TUI skill discovery; added regression assertion in `discover_skills_for_paths_only_scans_grow_config`.
- **Dynamic `$GROW_HOME` label in `grow mcp doctor`**:
  - `crates/grow-runtime/src/config.rs`: added `user_config_display_label_for(home, default_home)` (`~/.grow/config.toml` when `home == default_home`, `$GROW_HOME/config.toml` when `GROW_HOME` is customized) and unit test `user_config_display_label_distinguishes_default_and_custom_grow_home`.
- **TUI `/docs` and `/tutorial` labels**:
  - `crates/codegen/pager/src/docs.rs`: updated `How-to Guides` entry subtitle from `config.toml, pager.toml` to `config.toml, [pager] appearance`.
  - `crates/codegen/pager/src/tutorial_docs.rs`: updated `Teach Grow Your Project` blurb from `just ask — AGENTS.md, skills, memory` to `just ask — AGENTS.md, skills, themes`.

## 2. Tier 2: `config.example.toml`, Embedded Tutorials & User Guides
- **`config.example.toml`**:
  - Rewrote as the authoritative Grow 3.x configuration template covering `[cli]` (including `crash_handler`), `[ui]`, `[pager]` (`[pager.terminal]`, `[pager.animation]`, `[pager.prompt]`, `[pager.scrollback.*]`), `[models]` (`default`, `subagent`, `classifier`, `compaction`, `session_title`), `[provider.<id>]` + `[provider.<id>.models.<slug>]` (3 protocols), `[retry]`, `[recall]`, `[agent]`, `[subagents]`, `[goal]`, `[toolset.*]`, `[web_fetch]`, `[lsp]`, `[sandbox]`, `[permissions]`, `[mcp]`, `[mcp_servers.*]`, `[skills]`, `[hooks]`, `[dashboard]`, and `[folder_trust]`.
  - Verified lossless parsing via `repository_config_example_toml_parses_cleanly_as_v3_runtime_config` in `grow_runtime::config::tests`.
- **Embedded `tutorial/*.md` & `user-guide/*.md` (`$GROW_HOME/cache/docs/user-guide/`)**:
  - Updated tutorial topics (`01`, `05`, `06`, `07`, `08`, `09`) and user guides (`README.md`, `01`, `02`, `03`, `04`, `05`, `06`, `07`, `08`, `10`, `11`, `12`, `14`, `16`, `17`, `18`, `19`, `20`, `21`, `22`, `23`, `24`, `25`) to match `GrowPaths`, unified `config.toml` tables, Solaris `v2.0.1` primitives (`spawn_conversation` / `query_conversations` / `message_conversation` / `recall` / `search_tools` / `todo_write`), `/dashboard`, `/extensions`, `/usage context`, `/trajectory`, and timeline-only `/rewind`.
  - Audited all 33 files (`config.example.toml`, 9 tutorial topics, 23 user-guide files) with automated regex checks confirming zero stale `pager.toml`, `trusted_folders.toml`, `$GROW_HOME/sessions`, `grow-session.json`, `file-baselines`, `[toolset.permissions]`, `[toolset.web_fetch]`, `grow inspect`, or `/agents` command references remain.

## 3. Tier 3: Source Doc-Comment & Test Alignment
- Updated internal module/function docstrings across `grow-runtime`, `tools`, `diagnostics`, `sandbox`, `update`, `pager-render`, and `pager` to reflect `$GROW_HOME/state/sessions/`, `$GROW_HOME/state/session-files/`, `$GROW_HOME/bin/vendor/`, `$GROW_HOME/logs/debug/`, `$GROW_HOME/logs/sandbox-events.jsonl`, `$GROW_HOME/logs/memtrace/`, `$GROW_HOME/cache/version.json`, `~/.grow/state/last-copy.txt`, `$GROW_HOME/trust.toml`, and `[pager]` in `$GROW_HOME/config.toml` (plus `grow_paths().vendor_dir()` in `bundled_binaries_extract_and_run`).

## 4. Test & Validation Results
- `openspec validate --all --strict --no-interactive`: 18 passed, 0 failed.
- `cargo test --locked -p grow-runtime --lib presets::tests:: -- --test-threads=1`: passed.
- `cargo test --locked -p grow-runtime --lib trust::tests:: -- --test-threads=1`: passed.
- `cargo test --locked -p grow-runtime --lib config::tests:: -- --test-threads=1`: passed.
- `cargo test --locked -p tools --lib skills::`: passed.
- `cargo test --locked -p tools --lib embedded_search_tools::`: passed.
- `cargo test --locked -p agent --lib prompt::`: 201 passed, 0 failed.
- `cargo test --locked -p pager --lib docs::`: 19 passed, 0 failed.
- `cargo test --locked -p pager --lib tutorial_docs::`: 4 passed, 0 failed.
- `cargo test --locked -p pager-render --lib`: 1037 passed, 0 failed.
- `cargo check --locked -p cli -p pager -p diagnostics -p sandbox -p update`: passed cleanly.
- `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/tests -p "test_release_regression_contract.py"`: 17 passed, 0 failed.
- `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/tests -p "test_release_build_identity.py"`: passed.
