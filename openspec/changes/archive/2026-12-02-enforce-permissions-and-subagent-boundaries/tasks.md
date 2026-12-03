# Tasks

- [x] Parse `[subagents].permission_mode` (and `[permissions].default_mode` fallback) in `crates/grow-runtime/src/config.rs`.
- [x] Add `subagent_permission_mode` to `LiveToolGateState`, enforce child vs root permission mode separation, block root `allow_all_edits_in_session` leak to subagents, and add defense-in-depth denial of `ROOT_ONLY_CONTROL_TOOLS` for child conversations in `crates/grow-runtime/src/tools.rs`.
- [x] Clear `allow_all_edits_in_session` on downgrade in `set_permission_mode_for`, sync `subagent_permission_mode` on hot-reload, strip `ROOT_ONLY_CONTROL_TOOLS` & apply CLI tool clamps to subagent profiles, withhold dynamic `mcp:*` from `read_only` subagents, and respect `inherit_skills == false` in `crates/grow-runtime/src/controller.rs` / `presets.rs`.
- [x] Restrict Pager's `is_always_approve()` auto-approval fast path in `crates/codegen/pager/src/app/runtime_handler.rs` to `conversation_id == "main"`.
- [x] Add unit tests covering subagent permission isolation, `allow_all_edits_in_session` reset, root-only tool denial, read-only `explore` MCP/skills gating, and CLI tool clamps on subagents.
- [x] Run `cargo test -p grow-runtime --lib`, `cargo test -p pager --lib runtime_handler::tests`, and `openspec validate --all --strict --no-interactive`.
