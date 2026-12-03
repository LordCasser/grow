# Design: Optimize Startup Latency

## 1. Bounded Unix KKP Probe (`pager-render::terminal::kitty_keyboard`)
- Query bytes: `\x1b[?u\x1b[c` (identical to crossterm's query + DA1 sentinel).
- Read via existing `probe::read_tty_reply(Duration::from_millis(200), is_da1_reply_end)`.
  - `is_da1_reply_end(buf, byte)` returns `true` when `byte == b'c'` and `buf` contains `\x1b[?` followed by digits/semicolons ending in `c` (so terminals that reply to DA1 finish in < 1 ms, identical to crossterm).
  - Silent/non-responding terminals time out at 200 ms instead of 2,000 ms, with `probe::finish_after_deadline` still draining any in-flight ESC sequence.
- `parse_keyboard_enhancement_reply(bytes) -> bool` returns `true` iff `bytes` contains `\x1b[?<digits>u`.
- Non-Unix targets continue delegating to `crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false)`.

## 2. Deterministic Stamp for `extract_user_guide_docs` (`pager::docs`)
- Compute `user_guide_stamp()` from `VERSION_WITH_COMMIT` + a deterministic FNV-1a 64-bit hash over every `(filename, content)` in `USER_GUIDE`.
- Store stamp at `<docs_dir>/.stamp` (non-`NN-*.md`, so stale cleanup never deletes it).
- At entry to `extract_user_guide_docs`: if `<docs_dir>/.stamp` equals `user_guide_stamp()`, return immediately (1 small file read instead of 22 file writes + `read_dir`).
- Otherwise write all docs, clean stale `NN-*.md` files, and write `.stamp`.

## 3. Single-Pass Config Loading (`cli`, `pager-render`, `pager`)
- `pager-render`:
  - `ConfigWatcher::from_toml(root: &toml::Value) -> Self`
  - `theme::cache::resolve_initial_theme_from(root: &toml::Value) -> ThemeKind` (and `resolve_initial_theme_no_osc11_from`)
  - `appearance::permission_cursor::prime_from_toml(root: &toml::Value)`
  - `appearance::cache::prime_from_toml(ui: &UiConfig, root: &toml::Value)` — seeds every appearance cache cell directly from `ui` + `root["ui"]` without hitting disk.
- `cli/src/main.rs`:
  - Load `raw_config: Option<toml::Value>` once at startup; reuse it for `crash_handler`, `channel`, `auto_update`, sandbox `RuntimeConfig::from_toml`, and pass `preloaded_config` into `pager::app::run_with_config(...)` (keeping `pager::app::run(...)` as a thin wrapper calling `run_with_config(..., None)` so integration tests stay clean).
- `pager/src/app/mod.rs` & `event_loop.rs`:
  - Parse `initial_ui` once via `load_initial_ui_config_from(&raw_config)`.
  - Call `appearance::cache::prime_from_toml(&initial_ui, &raw_config)` before `AppView::new()` so `ScrollConfig::from_settings()` and `appearance::cache::load*()` read in-memory cells.
  - Seed `config_session_bools` via `load_initial_config_session_bools_from(&raw_config)`, `seed_trust_state` via `feature_enabled(Some(raw_config))`, and remove duplicate `ActionRegistry::defaults_for`, `ScrollConfig::from_settings()`, and `cwd_has_git_ancestor` recomputations.

## 4. Post-First-Paint MCP Warmup (`pager`)
- Remove the pre-`event_loop` `tokio::spawn(warmup_rt.sync_mcp_servers_background(...))` in `pager/src/app/mod.rs`.
- Spawn it in `event_loop.rs` immediately after `presenter.request_presentation(&mut app, terminal, false)` so Frame 1 reaches the terminal with zero child-process `fork`/`exec` contention.

## 5. Eliminate Duplicate `skill_discovery` & Trim `primary_presets` (`grow-runtime`)
- `tools.rs::build_session_toolset`: set `base_def.discover_skills = false` before `AgentBuilder::from_definition(base_def)` (Solaris v0.9.0 owns `load_skill` via `build_solaris_skills_surface`).
- `controller.rs::list_skills_with_overrides_for`: when an open session `state` exists, clone `state.available_skills.read()` and re-apply `state.overlay` instead of re-walking the filesystem (disk changes already refresh `state.available_skills` via `refresh_active_skills_surface` and `reconcile_from_disk_with_hint`).
- `presets.rs::build_session_prompt_catalog_in`: pre-render `primary_presets` only for the default root agent (`"grow"`) across `ALL_BEHAVIORS` (5 entries, 100% deterministic from `(cfg, cwd)` so `Profile("grow").implementationHash` stays invariant); non-default primary agents continue rendering on demand in `open_or_create_volume`, `switch_agent`, and `apply_behavior_transition`.
