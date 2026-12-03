# Design: Runtime and TUI Infrastructure Fixes

## 1. Pre-create `session_files_dir`
- In `crates/grow-runtime/src/tools.rs::build_session_toolset`, call `std::fs::create_dir_all(volume_dir)` prior to `ResourcesPersistence::local(volume_dir.join("resources.json"))` so terminal command logs and tool resource state always persist under `$GROW_HOME/state/session-files/<session_id>/` instead of falling back to `/dev/null` (`/dev/terminal/...`).

## 2. Authoritative `QueryPromptStatus`
- Add `PromptStatusSnapshot` (`Running { turn_start_ms }`, `Queued { position }`, `Terminal { stop_reason, agent_result }`, `Absent`) in `grow-runtime` and implement `RuntimeController::query_prompt_status_for(&self, session_id: Option<&str>, prompt_id: Option<&str>) -> Option<PromptStatusSnapshot>`.
- Inspect Solaris `session.turns(Some("main"))`, `draft_queue`, and `is_root_conversation_active(&state.session)` to return live turn status.
- In `crates/codegen/pager/src/app/root/effects/mod.rs`, call `runtime.query_prompt_status_for(...)`, populate `observation_source: Some("runtime")` and `response_control_epoch: Some("in-process")`, and map `PromptStatusSnapshot` to `PromptStatusWire`.

## 3. Loopback Endpoint Validation Exemption
- Expose `pub fn is_loopback_base_url(raw: &str) -> bool` from `crates/grow-runtime/src/config.rs` (reused by `controller.rs`).
- In `RuntimeConfig::validate_llm_configuration`, allow keyless configurations when `is_loopback_base_url(&entry.base_url)` is true, while continuing to reject keyless remote endpoints.

## 4. Structured Tool Input & `ToolOutput` Propagation
- Add a bounded FIFO cache (`IndexMap<String, CachedToolCallIo>`, cap 128) on `LiveToolGateState` keyed by `ctx.call_ref`:
  - Record `raw_input` (`scoped_args`) before tool execution.
  - Record `structured_output: serde_json::to_value(&run_res.output).ok()` upon completion (without altering the concise JSON returned to Solaris/LLM).
- Add `raw_output: Option<Value>` to `RuntimeEvent::ToolCallState` and populate `raw_input` and `raw_output` in `project_solaris_watch_event`.
- In `pager/src/app/runtime_handler.rs`, pass structured `raw_output` when present (avoiding `Value::String` as `raw_output` on `ToolKind::Edit`), and in `pager/src/diff.rs::extract_edit_hunks`, only attempt `serde_json::from_value::<ToolOutput>` when `raw.is_object()`.
