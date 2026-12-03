# Design: Heal Stale Model Bindings on Session Resume

## Context
Solaris enforces two invariants on cold session open:
1. `Session::rebind` runs `check_active_branch_referential_integrity` over every `conversation:*` record on the active branch and rejects with `409` if any `activeBinding.model` is absent from `surface.providers` or disallowed by the conversation's profile.
2. `Session::submit`, `Session::directive` (except `cancel`), `Session::compact`, and `Session::run_sideband_for` call `ensure_compatible()` first and reject with `409 implementation-incompatible` whenever `boundHash != availableHash`.

When a model in `config.toml` is deleted or renamed (including upgrading from pre-`v0.14.0` synthetic keys like `magpie--anthropic-messages/glm-5.4` to canonical `magpie/glm-5.4`), `rebind()` fails and `directive("model", ...)` cannot run, creating a Catch-22 deadlock.

## Decisions
- **Zero-overhead fast path**: Normal healthy sessions (where `implementation.compatible == true` or plain `s.rebind(None, None)` succeeds) execute zero extra calls.
- **Sanctioned API healing flow (`heal_stale_model_bindings_and_rebind`)**:
  1. Run `let _ = s.recover().await;` before rebind so interrupted `"active"` conversations settle to `"idle"` / `"paused"` without triggering `session-busy` or queueing binding directives.
  2. Call `s.rebind(None, None).await`. Only on error, inspect `s.conversations().list()` for any conversation whose `activeBinding.model` is not in `cfg.models`.
  3. Map each stale key `raw_model` (`<prov>/<slug>`) to a valid replacement in `cfg.models`:
     - If `raw_model` has a `--`-delimited provider prefix whose base `<base_prov>/<slug>` exists in `cfg.models`, select `<base_prov>/<slug>`.
     - Else for `main`, prefer `selected_model` (if in `cfg.models`).
     - Else if exactly one model in `cfg.models` shares `/<slug>`, select it.
     - Else fall back to `cfg.subagent_model` (for children, if in `cfg.models`), `selected_model`, or `profile_default_model`.
  4. Construct temporary `bridge_models` cloning each replacement entry under `(raw_prov, raw_model)` (including the conversation's persisted `effort` in `reasoning_efforts` if needed so bridge rebind succeeds), apply via `server.update_surface`, and call `s.rebind(None, None)`.
  5. For every non-closed stale conversation (`lifecycle != "closed"`), apply a binding-only `followUp` directive `[{"type": "model", "model": replacement}]` (plus `{"type": "effort", "effort": null}` if the conversation's persisted effort is unsupported by the replacement).
  6. Restore the clean catalog via `server.update_surface(clean_providers, clean_profiles)`.
     - If clean restore succeeds, run final `s.rebind(None, None)` so zero bridge state remains.
     - If clean restore fails (only when a `closed` child conversation still references a stale model), retain those bridge entries in `retained_models_init` and `live_models` so the session stays compatible across live config reloads and future turns.
- **No journal file surgery**: All durable changes flow through Solaris `rebind` and `directive`, preserving journal integrity, hashing, and locks.
