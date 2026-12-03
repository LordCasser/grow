# Verification: `heal-stale-model-bindings-on-resume`

## Scope Verified
- `open_or_create_session` (`create_new == false`) runs `session.recover()` prior to rebind, detects stale `activeBinding.model` entries when `Session::rebind` fails, bridges missing keys via `AgentServer::update_surface`, rebinds, migrates all non-closed stale conversations via binding-only `followUp` directives (clearing unsupported `effort` when needed), and restores the clean surface (retaining only dead keys still referenced by `closed` child conversations).
- Verified by `load_session_heals_stale_model_bindings_for_main_and_closed_children`:
  - Legacy `magpie--anthropic-messages/glm-5.4` on `main` migrates durably to canonical `magpie/glm-5.4`, removes the temporary bridge completely, exposes real `context.total == 1_000_000` (not `200K` fallback), sets `implementation.compatible == true`, and succeeds on subsequent `submit_prompt_for`.
  - Sessions with a `closed` child bound to a deleted model (`removed/old-child`) still heal `main`, retain only the closed-child bridge entry, and succeed on subsequent `submit_prompt_for`.

## Commands & Results
- `cargo test -p grow-runtime --lib --quiet`: **97 passed; 0 failed** (2.56s).
- `cargo build --release -p cli --bin grow`: **succeeded** (31.70s).
- `openspec validate --all --strict --no-interactive`: **passed** (pre-archive and post-archive).
