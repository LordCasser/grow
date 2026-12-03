# Tasks: Optimize Startup Latency

- [x] 1. Implement bounded 200 ms Unix KKP+DA1 probe in `pager-render::terminal::kitty_keyboard` with parser/terminator unit tests and wire into `pager::app::init_terminal`.
- [x] 2. Add deterministic `.stamp` skip fast-path to `pager::docs::extract_user_guide_docs` with unit test verifying idempotent skip and stale/mismatch re-extraction.
- [x] 3. Add `from_toml` / `prime_from_toml` zero-disk helpers in `pager-render` (`ConfigWatcher`, `theme::cache`, `appearance::cache`, `appearance::permission_cursor`) and eliminate redundant `config.toml` disk reads and duplicate initializations across `cli/src/main.rs`, `pager/src/app/mod.rs`, and `event_loop.rs`.
- [x] 4. Defer background MCP server warmup spawn to immediately after Frame 1 presentation in `event_loop.rs`.
- [x] 5. Disable unused `AgentBuilder` `discover_skills` in `grow_runtime::tools::build_session_toolset`, reuse `state.available_skills` in `list_skills_with_overrides_for` for open sessions, and trim `build_session_prompt_catalog_in` `primary_presets` to the default root agent's behaviors.
- [x] 6. Run unit tests (`pager-render`, `pager`, `grow-runtime`), re-benchmark PTY startup + `GROW_INSTRUMENTATION=1` before vs after, rebuild `grow`, and record evidence in `verification.md`.
