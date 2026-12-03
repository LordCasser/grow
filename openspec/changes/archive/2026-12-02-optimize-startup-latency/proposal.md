# Proposal: Optimize Startup Latency

## Why
Real PTY + `GROW_INSTRUMENTATION=1` profiling on Grow v3.0 revealed six concrete startup bottlenecks that add hundreds of milliseconds (and up to 2,000 ms on silent/slow terminals) across CLI launch, first paint, and first session open/create:
1. **Unbounded 2,000 ms KKP probe stall**: `crossterm::terminal::supports_keyboard_enhancement()` hardcodes a 2,000 ms blocking poll when a terminal/PTY/multiplexer does not reply promptly to `CSI ? u` + `DA1` (measured `2,086.8 ms` to first paint).
2. **22 unconditional synchronous doc writes on every launch**: `pager::docs::extract_user_guide_docs` writes ~350 KB across 22 files and scans the directory in `cli/src/main.rs` before the Tokio runtime even starts.
3. **23+ redundant reads and parses of `config.toml` before Frame 1**: `cli/src/main.rs`, `pager/src/app/mod.rs`, `ConfigWatcher::start`, `theme::cache::resolve_initial_theme`, `appearance::cache::load*`/`prime`, `permission_cursor::prime`, `load_initial_ui_config`, `load_initial_config_session_bools`, and `seed_trust_state` each re-read and re-parse `~/.grow/config.toml` independently, plus `ActionRegistry::defaults_for` and `ScrollConfig::from_settings` are computed multiple times.
4. **Pre-first-paint MCP child-process contention**: `warmup_rt.sync_mcp_servers_background` spawns all configured MCP servers (19 in typical power-user setups) BEFORE `event_loop::run()` renders Frame 1, contending with core initialization and `display_refresh_startup`.
5. **Duplicate `skill_discovery` filesystem scans (3× per session start)**: `build_session_toolset` leaves `base_def.discover_skills = true` even though Solaris v0.9.0 owns `load_skill` (pure dead work), and `list_skills_with_overrides_for` re-scans disk right after `open_or_create_volume` already populated `state.available_skills`.
6. **Redundant `N_agents × 5_behaviors` primary prompt pre-rendering**: `build_session_prompt_catalog_in` eagerly renders primary prompt templates for all ~17 non-subagent-only agents × 5 behaviors on every session open/create, even though `Profile("grow")` only needs the default root agent's 5 behavior presets (remaining deterministic for `implementationHash`) and non-default agents render on demand during `switch_agent`/`apply_behavior_transition`.

## What Changes
- Replace Unix `crossterm::terminal::supports_keyboard_enhancement()` with a bounded 200 ms KKP+DA1 probe in `pager-render::terminal::kitty_keyboard` built on existing `terminal::probe` primitives (with late-reply draining).
- Add a deterministic `.stamp` fast-path to `pager::docs::extract_user_guide_docs` so unchanged docs skip 22 synchronous writes and directory cleanup.
- Load `config.toml` once and thread the parsed `toml::Value` through `cli` → `pager::app::run` → `ConfigWatcher::from_toml`, `theme::cache::resolve_initial_theme_from`, `appearance::cache::prime_from_toml`, `permission_cursor::prime_from_toml`, `load_initial_ui_config_from`, `load_initial_config_session_bools_from`, and `seed_trust_state`, removing duplicate `ActionRegistry` / `ScrollConfig` / git ancestor work.
- Trigger background MCP warmup immediately after Frame 1 presents rather than before `event_loop::run()`.
- Set `base_def.discover_skills = false` in `grow_runtime::tools::build_session_toolset`, reuse `state.available_skills` in `RuntimeController::list_skills_with_overrides_for` when a session is active, and pre-render only the default root agent's behavior presets in `build_session_prompt_catalog_in`.

## Impact
- **Modified crates**: `pager-render`, `pager`, `cli`, `grow-runtime`.
- **Behavioral contracts**: Unchanged (`skip_specs: true`).
