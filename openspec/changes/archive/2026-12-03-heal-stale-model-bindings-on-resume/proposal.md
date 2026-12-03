# Proposal: Heal Stale Model Bindings on Session Resume

## Why
When a user resumes an existing session whose persisted `conversation:<cid>.activeBinding.model` is no longer present in the current `RuntimeConfig.models` catalog (for example after removing/renaming a model in `config.toml`, or upgrading from pre-`v0.14.0` synthetic split keys such as `magpie--anthropic-messages/glm-5.4` to canonical `magpie/glm-5.4`), `Session::rebind` fails with `409 model-not-found` while `Session::directive` and `Session::submit` fail with `409 implementation-incompatible`. Swallowing the `rebind` error leaves the resumed session permanently unusable (`0 / 200K` context meter and every prompt rejected).

## What Changes
- In `grow-runtime::controller::open_or_create_session` (`create_new == false`):
  - Run `session.recover()` before compatibility rebind so any crashed active conversation settles to `idle`/`paused`.
  - When `implementation.compatible == false` and initial `session.rebind(None, None)` fails because one or more conversations reference models absent from `cfg.models`, transparently heal stale bindings using only sanctioned Solaris public APIs:
    1. Resolve each stale model key to a valid configured replacement in `cfg.models` (matching canonical `<base_provider>/<slug>`, unique `/<slug>`, `selected_model`, or `profile_default_model`).
    2. Temporarily register bridge entries via `server.update_surface`, call `session.rebind(None, None)`, and issue binding-only `followUp` `directive`s on every non-closed stale conversation to migrate `activeBinding.model` (and clear unsupported `effort`) durably onto its configured replacement.
    3. Remove the temporary bridge entries via `server.update_surface` and rebind onto the pure canonical surface; if a closed child conversation still holds a dead reference (`409 model-in-use`), retain only the required bridge entries in `retained_models` / `live_models` so the session remains compatible and usable.
- Add end-to-end tests in `grow-runtime` verifying resume healing for both `main` (renamed/removed model key) and sessions with a closed child referencing a removed model.

## Capabilities

### New Capabilities
- None.

### Modified Capabilities
- `session-timeline`: Automatically heal stale conversation model bindings on session resume so removing or renaming a configured model never traps an existing session in an `implementation-incompatible` deadlock.

## Impact
- `crates/grow-runtime/src/controller.rs`
