# Design: Close Grow v3 Backlog (`AskUser` Displacement, PTY Harness Migration, Backlog Cleanup)

## 1. Local Modal Displacement vs Concurrent Runtime `AskUser` Queuing

`QuestionViewState` serves two distinct origins:
- **Runtime `AskUser`** (`local_kind.is_none()`, backed by a live Solaris `InteractionPrompt::AskUser` and `oneshot::Sender`).
- **Client-local wizard** (`local_kind.is_some()`, e.g. `Fork`, `NewSession`, `DoctorFix`, `ProjectSelect`, `AdvisoryReply`, holding no runtime sender).

When `InteractionPrompt::AskUser` arrives in `crates/codegen/pager/src/app/runtime_handler.rs`:
1. If `root.question_view` is `Some(qv)` with `qv.local_kind.is_none()`:
   - Preserve the active runtime interaction and append the new `QuestionViewState` to `root.question_queue`, setting `root.session.question_pending = true`.
   - Push no notice into scrollback.
2. If `root.question_view` is `Some(qv)` with `qv.local_kind.is_some()`:
   - Take the local modal, preserve its `stashed_prompt` (so the user's composer draft is never lost), clear `root.pending_project_create` if `ProjectSelect`, push a `RenderBlock::typed_notice(NoticeTone::Info, NoticeCategory::Lifecycle, kind.displacement_notice(), None)`, and immediately install the incoming runtime `QuestionViewState`.
3. Otherwise (`root.question_view.is_none()`):
   - Stash `root.prompt` and install the incoming runtime `QuestionViewState`.

`LocalQuestionKind::displacement_notice(&self) -> &'static str` centralizes the cancellation message for all local modal variants (preserving `"/fork cancelled because another question opened."` for `LocalQuestionKind::Fork`).

## 2. `pager-pty-harness` v3.0 Configuration Seeding

Grow v3.0 enforces strict BYOK model validation (`validate_llm_configuration`) requiring `[models].default` and matching `[provider.<id>.models.<slug>]` entries with a valid `base_url` (loopback URLs require no external API key, and an explicit `api_key` or loopback `base_url` satisfies validation).

To avoid duplicating manual config boilerplate across 100+ PTY tests:
- `ContentController` retains its normalized `Vec<MockModel>` (defaulting to `test-model` if empty) and automatically calls `seed_llm_config()` inside `ContentController::start_with_models`.
- `seed_llm_config()` writes a canonical v3 `config.toml` directly from `self.models`:
  - `[models] default = "mock/<first_id>"`
  - `[provider.mock] api_backend = "<first_backend_or_chat_completions>"`
  - `[provider.mock.options] base_url = "<self.url()>"`
  - One `[provider.mock.models.<quoted_id>]` table per model (using TOML-quoted keys so dotted IDs like `grow-build-0.1` or `grow-4.5` parse cleanly), including per-model `api_backend` when specified.
- `ContentController::append_config(&self, extra_toml: &str)` appends additional TOML sections (`[ui]`, `[mcp_servers.*]`, `[plugins]`) without overwriting the seeded `[models]` and `[provider.mock]` tables.
- `scripted.rs` appends `scenario.environment.config_toml` when the snippet does not declare `[models]` or `[provider.`, preserving the mock provider while allowing provider-override scenarios to replace it.
- Helpers in `tests/pty_e2e/common.rs` and individual PTY tests that previously clobbered `$HOME/.grow/config.toml` switch to `append_config`, and legacy `.replace("default = \"mock/mock\"", ...)` workarounds are removed.

## 3. `openspec/backlog.md` Hygiene

- Empirically verified `cargo test -p fast-worktree --features metadata --lib` passes 323/323 (`GrowHomeFixture::new` already canonicalizes `$GROW_HOME`).
- Archived 2026-12-01 entries (`optimize-session-load-and-session-pool`) and closed v2 Shell/Sampler/ACP-gateway entries are removed from the active backlog (their full historical records remain in `openspec/changes/archive/`).
- Only genuinely open/deferred cross-version items remain in `openspec/backlog.md`.
