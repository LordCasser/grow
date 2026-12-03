## Tasks

### 1. Replace `BehaviorId::Clarify` with `BehaviorId::Orchestrator` (`tool-types`, `grow-runtime`, `pager`, `pager-minimal`)
- [x] 1.1 Replace `BehaviorId::Clarify` with `BehaviorId::Orchestrator` (`"orchestrator"`, `locks_primary_agent()`) in `crates/common/tool-types/src/behavior.rs` and update all matches across `grow-runtime`, `pager`, `pager-minimal`, and user guides.
- [x] 1.2 Implement built-in `orchestrator` coordinator prompt (`presets.rs`) enumerating all delegatable agents, narrow `Orchestrator` domain tools to read-only inspection + `worktree_land` (never passing `RESERVED_TOOL_NAMES`), lock `/agent` switching while `Orchestrator` is active (`controller.rs` + `pager`), and restore previous agent/unnarrowed tools on exit.

### 2. Host-Only `worktree_land` Tool & Worktree Safety (`grow-runtime`)
- [x] 2.1 Implement `diff_isolated_worktree`, `apply_isolated_worktree`, and `remove_isolated_worktree` in `crates/grow-runtime/src/worktree.rs`, and register root-only `worktree_land(action, conversation_id)` in `tools.rs` capturing a Stage 4 `ShadowGitCheckpoints` snapshot before `apply`.
- [x] 2.2 Enforce hard worktree write fence (`403 worktree-escape-denied`) in `tools.rs` for `effective_cwd != base_cwd`, fail closed on git worktree creation errors in `build_spawn_resolver`, and fix root `default_retention = None` / `max_active_children = 16` + `Ephemeral` read-only subagent retention in `controller.rs`.

### 3. Interaction Queue, `ask_user`, Progress Attribution, DraftQueue Images & Subagent Steer (`grow-runtime`, `pager`)
- [x] 3.1 Fix `BashOutputChunk` `conversation_id` attribution (`call_conversations` map in `LiveToolGateState`) and preserve `ContentPart::Image` attachments in `DraftQueue` (`submit_prompt_for`, idle drain, `queue_interject_for`).
- [x] 3.2 Add `RuntimeController::steer_conversation_for` and lightweight child `steer`/`cancel` handling + read-only child `TaskBoard` tree aggregation in `pager`.
- [x] 3.3 Fix `parse_ask_user_questions` for Solaris's native `{question, options, multiSelect}` schema, add `question_queue` on `AgentView` (no concurrent overwrite/fake answers), call `ensure_child_subagent` on `InteractionRequested`, and render `[1/N pending]` on `PermissionView`.

### 4. Tests, Docs & Archival
- [x] 4.1 Add unit tests covering `Orchestrator` tool narrowing & `/agent` lock, worktree absolute-path escape denial, `worktree_land(diff|apply|discard)` with shadow-git checkpointing, Solaris `ask_user` schema parsing & concurrent `question_queue`, and `DraftQueue` image preservation.
- [x] 4.2 Update `docs/architecture/README.md`, `crates/grow-runtime/README.md`, and pager user docs; verify `tool-types`, `grow-runtime`, `pager`, `pager-minimal`, `cli`, and `cargo build --bin grow`; record `verification.md`, validate, and archive.
