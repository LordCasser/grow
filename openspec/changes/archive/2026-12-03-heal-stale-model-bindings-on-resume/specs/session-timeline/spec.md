## ADDED Requirements

### Requirement: Cold session resume heals stale conversation model bindings
When `grow-runtime` resumes an existing session whose `implementation.compatible` is `false` and `Session::rebind` fails because one or more persisted conversations reference a `model` absent from the active `RuntimeConfig.models` catalog (such as a deleted, renamed, or legacy split-protocol model key), `grow-runtime` SHALL resolve each stale model key to a configured replacement model in `RuntimeConfig.models`, temporarily bridge the surface via `AgentServer::update_surface` and `Session::rebind`, issue binding-only `followUp` directives on all non-closed stale conversations to durably migrate `activeBinding.model` (clearing persisted `effort` only when unsupported by the replacement), and then restore the clean surface and rebind. If a `closed` child conversation still prevents removing a bridge entry (`model-in-use`), `grow-runtime` SHALL retain that entry in the session's `retained_models` / `live_models` so the session remains compatible and accepts prompts.

#### Scenario: Resuming a session whose main model key was renamed or removed heals and accepts prompts
- **WHEN** a persisted session has `conversation:main.activeBinding.model = "magpie--anthropic-messages/glm-5.4"` (or any model key absent from current `config.toml`) and is opened via `load_session` while `"magpie/glm-5.4"` is configured
- **THEN** `load_session` durably migrates `conversation:main.activeBinding.model` to `"magpie/glm-5.4"`, removes the temporary bridge from the live Solaris surface, leaves `implementation.compatible == true`, populates `ContextInfo.total` from `"magpie/glm-5.4"`'s real `context_window` rather than the `200K` fallback, and subsequent `submit_prompt` calls succeed without `implementation-incompatible`

#### Scenario: Resuming a session with a closed child referencing a removed model remains usable
- **WHEN** a persisted session contains a `closed` child conversation bound to a removed model key alongside `main`
- **THEN** `load_session` migrates `main` (and any non-closed children) to configured replacements, retains only the bridge entry required for the `closed` child so `implementation.compatible == true`, and subsequent `submit_prompt` calls on `main` succeed
