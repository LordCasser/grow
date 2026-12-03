# Design: Multi-Protocol Provider Mapping & Pre-Session Model Switch Projection

## 1. Multi-Protocol Provider Primary Grouping and Canonical Projection (`grow-runtime`)

### Root Cause
`crates/grow-runtime/src/config.rs::parse_provider_models` already reads provider-level `api_backend` (`protocol`) and `base_url` (`prov_base_url`), then resolves each model's effective `model_protocol` and `base_url`. However, `ResolvedModelEntry` discarded the provider-level defaults.

When `crates/grow-runtime/src/controller.rs::build_solaris_providers_and_key_map` grouped models into Solaris providers, it populated `primary_group[provider_id]` from the first entry seen in `models.values()`. Because TOML tables deserialize into `BTreeMap`, `claude-opus-5-5` (which overrides `api_backend = "messages"`) was visited before `gpt-*` and `grok-*` (which inherit `[provider.magpie].api_backend = "responses"`). Every `responses` model was therefore moved into `magpie--openai-responses/<slug>`, causing `conversation_spawn(model: "magpie/grok-4.7-fast")` to fail `validate_model_for_profile` with `model-not-allowed`.

### Design
1. Share a helper `resolve_provider_defaults(prov_tbl)` in `crates/grow-runtime/src/config.rs` and expose `RuntimeConfig::provider_default_groups(&self) -> IndexMap<String, (ProviderProtocol, String)>` derived from `self.raw` (no extra struct fields needed on `ResolvedModelEntry` or `RuntimeConfig`).
2. In `build_solaris_providers_and_key_map(models, provider_defaults)`:
   - Seed `primary_group` from `provider_defaults` (`(protocol, trimmed base_url)` declared on `[provider.<id>]`), falling back to the first seen model only for providers not present in `provider_defaults`.
   - Models matching their provider's declared `(protocol, base_url)` keep the unsuffixed `<provider_id>/<slug>` Solaris key. Models overriding protocol or base URL continue to map to `<provider_id>--<protocol>[--<hash>]/<slug>` until Solaris SDK supports per-model protocol/auth overrides natively.
3. Add a pure helper `canonicalize_solaris_model_key(raw: &str, model_key_map: Option<&IndexMap<String, String>>) -> String`:
   - First checks `model_key_map` reverse lookup (`solaris_key == raw` -> canonical `grow_key`).
   - Otherwise, if the provider segment matches `<provider>--<solaris_protocol>[--<hash>]` (where `<solaris_protocol>` is `chat-completions`, `openai-responses`, or `anthropic-messages`), strips the synthetic `--...` suffix to `<provider>/<slug>` so reopened historical sessions with older synthetic groupings also display cleanly without ever mutating legitimate provider IDs containing `--`.
4. Pass `model_key_map` into `build_subagent_entry_from_conv` / `build_subagent_entry_by_id` so `SubagentEntry.model` always reports canonical Grow `<provider>/<slug>`.

## 2. Bootstrap Model Catalog & Pre-Session / Mid-Turn Switch Feedback (`pager`)

### Root Cause
1. `model_state_from_runtime_config` (`crates/codegen/pager/src/app/runtime_handler.rs:3160`) manually built `ModelInfo::new(...)`, omitting `description`, `provider_id`, `protocol`, `context_window`, typed `reasoning_efforts`, and using legacy `meta` keys (`contextWindow`, `supportsImages`) instead of `ModelInfo::from_resolved`.
2. In `crates/codegen/pager/src/app/root/dispatch/router.rs:871-912`, when `agent.session.session_id` is `None`, `Action::SwitchModel` and `Action::PatchEffort` only stored `agent.session.deferred_model_switch` and returned `vec![]` with no UI update or toast.
3. `AgentView` rendering (`render.rs:812`, `1392`, `2879`) and picker construction (`input.rs:1373`, `modal_routing.rs:198`, `736`) read raw `self.session.models`, ignoring `deferred_model_switch` when pre-session and ignoring `sampling_control_target()` when picking options.

### Design
1. **Single-source bootstrap catalog**: Replace the manual `ModelInfo` assembly loop in `model_state_from_runtime_config` with `grow_runtime::types::ModelInfo::from_resolved(entry)`.
2. **Pre-session display projection without violating committed-session invariants**:
   - Add `AgentSession::models_for_display(&self) -> std::borrow::Cow<'_, ModelState>`:
     - When `self.session_id.is_none()` and `self.deferred_model_switch.is_some()`, return `Cow::Owned(self.models_for_control_intent())` so the prompt footer, context-window denominator, and `Ctrl+X` effort item immediately display the chosen pre-session model and effort.
     - When `self.session_id.is_some()`, return `Cow::Borrowed(&self.models)` so active sessions continue projecting only the authoritative committed model until `RuntimeEvent::ModelChanged` arrives (preserving existing control-projection tests and specs).
   - In `open_command_picker`, `handle_arg_picker_input`, and `try_arg_picker_step_back_from_effort`, read `&self.session.models_for_control_intent()` so reopening `Pick model` or `Pick reasoning effort` reflects the newest desired target (`(current)` / `(active)`).
3. **Explicit user feedback on deferred and mid-turn switches**:
   - Helper `format_model_selection_label(models: &ModelState, model_id: &ModelId, effort: Option<ReasoningEffort>) -> String` formatting `<model_id>` or `<model_id> (<effort>)`.
   - In `Action::SwitchModel` and `Action::PatchEffort`:
     - When `session_id.is_none()`: store `deferred_model_switch`, then show toast `"Model selected: <label> — choose project directory to start"` when `agent.pending_project_create.is_some()`, else `"Model selected: <label>"`.
     - When `session_id.is_some()` and `agent.session.state.is_turn_running()`: if the requested `(model_id, effort)` differs from committed `(models.current, models.reasoning_effort)`, show toast `"Model queued for next turn: <label>"`.
4. **Propagate pre-session `deferred_model_switch` into project-picker `CreateSession`**:
   - In `dispatch_project_selected` (`fork.rs`) and `skip_picker_and_create_session` (`lifecycle.rs`), when `pending.model_id` is `None`, initialize `CreateSession.model_id` from `agent.session.deferred_model_switch.as_ref().map(|(m, _)| m.clone())` (keeping `deferred_model_switch` for `SessionCreated` only if an explicit `effort` or `cli_effort_token` still needs post-create application; if `effort.is_none()` and `cli_effort_token.is_none()`, clear it once handed to `CreateSession`).
