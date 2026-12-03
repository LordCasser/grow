# Verification — `fix-multiprovider-model-switch-and-spawn`

## Automated Test & Build Runs

1. **`cargo test -p grow-runtime --lib --quiet`**
   - Result: **94 passed; 0 failed** (including new tests `canonicalize_solaris_model_key_strips_synthetic_protocol_suffixes` and `multiprovider_primary_group_follows_declared_backend_and_allows_canonical_spawn`).
2. **`cargo test -p pager --lib --quiet`**
   - Result: **6,663 passed; 0 failed; 7 ignored** (including new tests `model_state_from_runtime_config_matches_from_resolved_metadata`, `pre_session_model_switch_updates_display_projection_toast_and_project_picker_create`, and `mid_turn_model_switch_shows_queued_toast_without_mutating_committed_model`).
3. **`cargo build --release -p cli --bin grow`**
   - Result: **Succeeded** (`target/release/grow` built cleanly).
4. **`PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke -- --ignored --test-threads=4`**
   - Result: **28/29 passed** in parallel; `small_screen_tip_survives_slow_turn` timed out on its 3s tip TTL under 4-thread parallel contention and was re-verified solo (`PAGER_BINARY="$PWD/target/release/grow" cargo test -p pager --test pty_e2e_smoke small_screen_tip_survives_slow_turn -- --ignored`): **1 passed; 0 failed** (10.69s). All **29/29** smoke scenarios verified green.
5. **OpenSpec Strict Validation**
   - `openspec validate --all --strict --no-interactive`: verified before and after archive.

## Scenario Coverage Check

- **Mixed-protocol provider primary group & canonical spawn (`model-sampling`)**: Covered by `multiprovider_primary_group_follows_declared_backend_and_allows_canonical_spawn` — verifies `magpie/grok-4.7-fast` stays canonical under `[provider.magpie]` `api_backend = "responses"`, sibling protocol-overridden models (`claude-opus-5-5` with `messages`) map to synthetic provider group keys, and Solaris `conversation_spawn` succeeds with `"magpie/grok-4.7-fast"`.
- **Canonical subagent model display (`model-sampling`)**: Covered by `canonicalize_solaris_model_key_strips_synthetic_protocol_suffixes` — strips synthetic `--chat-completions`/`--openai-responses`/`--anthropic-messages` (including hashed base URL) provider suffixes back to canonical `<provider>/<slug>`.
- **Bootstrap `ModelInfo` parity (`client-surfaces`)**: Covered by `model_state_from_runtime_config_matches_from_resolved_metadata`.
- **Pre-session display projection, toast feedback, Pick model `(current)`, & project-picker propagation (`client-surfaces`)**: Covered by `pre_session_model_switch_updates_display_projection_toast_and_project_picker_create`.
- **Mid-turn queued model toast without mutating committed model (`client-surfaces`)**: Covered by `mid_turn_model_switch_shows_queued_toast_without_mutating_committed_model`.
