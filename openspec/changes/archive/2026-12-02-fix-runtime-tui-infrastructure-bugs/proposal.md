# Proposal: Fix Runtime and TUI Infrastructure Bugs

## Why

Live Magpie TUI sessions exposed four runtime/TUI infrastructure bugs:
1. `build_session_toolset` initializes `ResourcesPersistence::local(volume_dir.join("resources.json"))` before `session_files_dir` exists on disk, silently falling back to `ResourcesPersistence::noop()` (`/dev/null`) and causing terminal tools to fail creating `/dev/terminal/call_*.log`.
2. `Effect::QueryPromptStatus` in Pager returns a stub (`response_control_epoch: None`, `Absent`), which triggers a false `"Session status identity changed; the turn remains open."` toast on long turns.
3. `RuntimeConfig::validate_llm_configuration` rejects keyless loopback endpoints (`127.0.0.1` / `localhost` / `::1`) even though runtime provider setup already supports them.
4. Watch `"tool"` events drop `raw_input` and pass plain `Value::String` as `raw_output`, preventing structured edit diff rendering and emitting `extract_edit_hunks` warnings.

## What Changes

- Pre-create `session_files_dir` before initializing `ResourcesPersistence::local` in `grow-runtime`.
- Implement `RuntimeController::query_prompt_status_for` and wire `Effect::QueryPromptStatus` in Pager with a stable `"in-process"` control epoch and real Solaris turn status.
- Share `is_loopback_base_url` in `grow-runtime::config` and exempt loopback endpoints from requiring `api_key` or `env_key` in `validate_llm_configuration`.
- Cache bounded per-call `raw_input` and structured `ToolOutput` JSON in `LiveToolGateState`, propagate them through `RuntimeEvent::ToolCallState`, and skip non-object `raw_output` in `pager::diff::extract_edit_hunks`.

## Impact

- Affected specs: `client-surfaces`, `configuration-rules`
- Affected crates: `grow-runtime`, `pager`
