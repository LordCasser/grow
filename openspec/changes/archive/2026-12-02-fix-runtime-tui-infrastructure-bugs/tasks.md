# Tasks

- [x] Pre-create `volume_dir` (`session_files_dir`) before `ResourcesPersistence::local` in `crates/grow-runtime/src/tools.rs`, and add bounded per-call `raw_input` + structured `ToolOutput` caching on `LiveToolGateState`.
- [x] Move `is_loopback_base_url` into `crates/grow-runtime/src/config.rs` and exempt loopback endpoints in `RuntimeConfig::validate_llm_configuration`.
- [x] Add `PromptStatusSnapshot`, `RuntimeController::query_prompt_status_for`, and `raw_output: Option<Value>` on `RuntimeEvent::ToolCallState` in `crates/grow-runtime/src/{lib.rs, events.rs, controller.rs}`.
- [x] Wire `Effect::QueryPromptStatus` in `crates/codegen/pager/src/app/root/effects/mod.rs`, consume structured `raw_output` in `crates/codegen/pager/src/app/runtime_handler.rs`, and skip non-object `raw_output` in `crates/codegen/pager/src/diff.rs`.
- [x] Add unit tests in `grow-runtime` and `pager` covering all 4 fixes.
- [x] Run `cargo test -p grow-runtime --lib`, `cargo test -p pager --lib`, and `openspec validate --all --strict --no-interactive`.
