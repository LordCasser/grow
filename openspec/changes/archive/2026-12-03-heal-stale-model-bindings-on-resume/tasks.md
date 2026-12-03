## 1. Stale Model Binding Healing on Resume (`grow-runtime`)
- [x] 1.1 Add replacement-model resolution and `heal_stale_model_bindings_and_rebind` helper in `crates/grow-runtime/src/controller.rs`, running `session.recover()` before rebind on `create_new == false` and bridging + migrating non-closed stale conversations cleanly via Solaris `update_surface`, `rebind`, and binding-only `directive`
- [x] 1.2 Retain bridge entries in `retained_models_init` and `live_models` only if removing the bridge fails due to a `closed` child conversation still referencing a stale model key

## 2. Tests & Verification
- [x] 2.1 Add `grow-runtime` integration tests covering resume healing for a renamed/removed `main` model (including legacy `magpie--anthropic-messages/glm-5.4` -> `magpie/glm-5.4`, live `context_budget`, and successful `submit_prompt`) and for a session containing a `closed` child bound to a removed model
- [x] 2.2 Run `cargo test -p grow-runtime --lib --quiet`, `cargo build --release -p cli --bin grow`, and `openspec validate --all --strict --no-interactive`; write `verification.md` and archive
