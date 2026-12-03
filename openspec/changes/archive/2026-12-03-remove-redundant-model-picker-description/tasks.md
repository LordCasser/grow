# Tasks: remove-redundant-model-picker-description

- [x] 1. Set `description: None` in `crates/grow-runtime/src/types.rs::ModelInfo::from_resolved` while keeping typed `provider_id` and `protocol`.
- [x] 2. Update `model_state_from_runtime_config_matches_from_resolved_metadata` in `crates/codegen/pager/src/app/runtime_handler.rs` to assert `description.is_none()`, typed `provider_id`/`protocol`, and empty picker item description.
- [x] 3. Run verification (`grow-runtime`, `pager`, `pager-minimal`, `openspec validate`), archive change, and rebuild `target/release/grow`.
