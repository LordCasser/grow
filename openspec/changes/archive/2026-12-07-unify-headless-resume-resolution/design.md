# Design: unify-headless-resume-resolution

## Architectural Decision: Single Source of Truth for CLI Session Startup

### Problem Summary

Grow already has a canonical CLI startup resolution module (`crates/codegen/pager/src/app/session_startup.rs` + `session_title_resolve.rs`) designed explicitly to prevent interactive TUI and headless mode from diverging:

1. **Pre-sandbox pinning (`crates/codegen/cli/src/main.rs` -> `PagerArgs::pin_local_resume_target`)**:
   - Runs before `saved_resume_profile()` and `apply_sandbox_for_startup()`.
   - Resolves an explicit non-UUID `--resume <arg>` in strict order:
     1. Exact session ID in `cwd` (`InCwd`).
     2. Exact session ID across any `cwd` (`OtherCwd`).
     3. Title match strictly within `cwd` via `select_by_title` (trimmed case-insensitive; sole `manual_title` wins among duplicates; remaining duplicates bail with candidate IDs).
   - Sets `resume_target_pinned = true` so post-sandbox materialization never re-runs title selection (preventing TOCTOU drift between sandbox profile selection and session open).

2. **Materialization (`session_startup::materialize_startup_for_cwd_in`)**:
   - Consumes `SessionStartupIntent` produced by `session_startup_intent_from_flags`.
   - `MostRecentForCwd` (bare `--resume` or `-c`/`--continue`): queries `list_sessions_in(grow_home, Some(cwd))` only; fails closed if no session exists for `cwd`.
   - Explicit `Resume` / `ForkFrom`: checks exact ID in `cwd`, then exact ID across any `cwd` (reporting original cwd to stderr and returning `original_cwd = Some(meta.cwd)`), then title within `cwd` only if `!is_uuid_shaped && title_resolution == Allowed`; otherwise fails closed immediately with `title_miss_hint` (non-UUID) or `"Session does not exist"` (UUID).
   - `NewWithId` / `ForkFrom` with explicit `-s`: validates UUID syntax and verifies `$GROW_HOME/state/sessions/<id>/journal.jsonl` does not already exist.

In v3 (`84d5c0c58`), `crates/codegen/pager/src/headless.rs` bypassed this module with an ad-hoc `resolve_resume_session_id` function that chained `.chain(all.iter())` for titles and fell back to `list_sessions(None)` for bare `--resume`, while leaving `HeadlessOptions::resume_title_pinned` unread.

### Why Explicit IDs Retain Cross-Directory Resolution & Original `meta.cwd`

In Grow v3 (`StorageLayout::PerSessionDir`), every session has a globally unique UUID under `$GROW_HOME/state/sessions/<id>/` and an immutable authoritative workspace binding `GrowSessionMeta.cwd`:

- Managed `--worktree` sessions (`grow -w`, `/fork --worktree`) persist `meta.cwd = $GROW_HOME/state/worktrees/sessions/<repo>/<id>/` while the user's shell or launcher `--cwd` remains at the main repo checkout. Resuming a worktree session from the repo root by ID requires cross-directory explicit-ID resolution.
- `grow sessions search` and exit hints (`grow --resume <id>`) also rely on explicit-ID cross-directory resume.
- `load_session` intentionally opens the session in `meta.cwd` rather than rebinding it to the caller's `--cwd`, because shadow-git `/rewind` checkpoints (`$GROW_HOME/state/checkpoints/<ws-hash>.git`), relative tool history, project hooks, and folder trust are bound to `meta.cwd`.
- Conversely, implicit/ambient selectors (`--resume <title>`, bare `--resume`, `-c`/`--continue`) are scoped strictly to the effective launch directory (`--cwd` or process cwd) and MUST NEVER fall back to another directory or worktree.

### Removal of Dead v2 Worktree Deferral

In Grow v2, `resolve_existing_session` had an `if ctx.has_worktree` deferral branch so a remote cloud session ID not yet present locally could be restored by a worktree resume handler. Grow v3 has no remote session store: every session lives locally under `$GROW_HOME/state/sessions/<id>/`, and `Effect::CreateWorktreeSession` calls `rt.fork_session(Some(&sid), ...)`, which always fails with `StorageError::NotFound` if the ID is absent locally. Removing that branch and its dead `deferred_local_miss` / `resume_local_miss` / `worktree_resume_failure_message` scaffolding eliminates false `"it will be restored into the new worktree"` messages and guarantees immediate fail-closed behavior for both TUI and headless `-w -r <missing>`.

### Relative `--cwd` Normalization

`PagerArgs::apply_cwd_from` previously called `std::env::set_current_dir(cwd)` without updating `self.cwd`. Passing a relative `--cwd ./worktree-b` caused `main.rs` (`RuntimeConfig::from_toml`, `apply_sandbox_for_startup`) and `headless::run` (`dunce::canonicalize(p)`) to re-evaluate `./worktree-b` relative to the already-changed directory. Updating `self.cwd` to the canonicalized `std::env::current_dir()` after `set_current_dir` keeps `args.cwd` and process cwd identical everywhere.

### Headless Startup Flow After Unification

```
headless::run(prompt, opts, cancel)
  1. Resolve effective_cwd (from opts.cwd or current_dir).
  2. Construct HeadlessEmitter.
  3. session_startup_intent_from_flags(SessionStartupFlags from opts)
       └─ Err => emitter.on_error + bail (no side effects, no controller started)
  4. materialize_startup_for_cwd(MaterializeCtx { title_resolution }, intent, &cwd_str)
       └─ Err => emitter.on_error + bail (no trust mutation, no controller, no LLM call)
  5. Grant folder trust (if opts.trust), load RuntimeConfig, parse rules/effort, create RuntimeController.
  6. Open session according to MaterializedStartup:
       - NewAuto | NewWithId { session_id } => controller.new_session(...)
       - Resume { session_id, .. } if opts.worktree.is_some() => controller.fork_session(Some(&session_id), None, true, worktree_label)
       - Resume { session_id, .. } => controller.load_session(&session_id)
       - Fork { parent_session_id, new_session_id, .. } => controller.fork_session(Some(&parent_session_id), new_session_id.as_deref(), false, None)
     Apply post-open overrides (restore_code, permission_mode_override, agent, model/effort, cli tools/rules) on Resume & Fork.
  7. Emit begin_session (using snap.cwd) and submit prompt.
```

### Verification Plan

- Hermetic unit tests in `session_title_resolve_tests.rs`, `session_startup.rs`, and `cli.rs` using isolated temp `grow_home` directories with real Solaris `PerSessionDir` volumes.
- Real-binary loopback mock E2E assertions in `scripts/test_cli_smoke.py` covering:
  - worktree B `--resume <title-only-in-A>` failing closed with zero mock requests,
  - worktree B bare `--resume` failing closed with zero mock requests,
  - worktree B `--resume <id-of-A>` succeeding in A's original `cwd` (verified via `streaming-messages-json` `system/init` `cwd` and turn replay),
  - relative `--cwd` working cleanly in headless mode.
- Full `cargo test`, `cargo clippy --no-deps`, `scripts/test_cli_smoke.py`, and `openspec validate --all --strict --no-interactive`.
