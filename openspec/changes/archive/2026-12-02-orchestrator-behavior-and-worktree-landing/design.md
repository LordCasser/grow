# Design: Orchestrator Behavior, `worktree_land`, and Multi-Subagent Hardening

## 1. `BehaviorId::Orchestrator` (Replacing `BehaviorId::Clarify`)
- `BehaviorId` becomes exactly 5 variants: `Normal`, `Orchestrator`, `Plan`, `Workflow`, `Goal`.
- `BehaviorId::Orchestrator`:
  - Wire id: `"orchestrator"`, display label: `"Orchestrator"`.
  - `locks_primary_agent() -> true`: `RuntimeController::switch_agent_for` rejects foreground agent changes while `BehaviorId::Orchestrator` is active; Pager `/agent` command and picker reflect the lock clearly.
  - System prompt: dedicated built-in Coordinator prompt (`orchestrator_behavior_prompt`) rendered independently of the session's previous primary coding agent, explicitly enumerating every delegatable subagent `profileId` (built-in `explore`, `general-purpose`, `coder`, `browser-use`, plus all user/project/CLI custom agents). Instructs batch `conversation_spawn` -> explicit `conversation_observe(conversationIds, wait: true)` convergence -> `worktree_land(diff | apply | discard)` landing -> concise user reporting.
  - Tool narrowing (`effective_tools_for_behavior`): narrows `activeBinding.tools` ONLY to read-only domain tools (`read_file` / `hashline_read`, `grep` / `hashline_grep`, `list_dir`, `lsp`) + `worktree_land`. Solaris `RESERVED_TOOL_NAMES` (`conversation_*`, `task_board`, `ask_user`, `read_artifact`) are never passed in `Directive("tools")` and stay auto-mounted; `parentBoundaryTools(P, S)` ignores `activeBinding.tools`, so spawned child conversations retain their full profile tool pools.
  - Leaving `Orchestrator` restores the session's prior primary agent instructions and clears `activeBinding.tools` via `null` (when unnarrowed).

## 2. Host-Only `worktree_land` Tool
- Registered directly in `grow-runtime/src/tools.rs` on the root `"main"` toolset only (excluded from every subagent profile).
- Arguments:
  - `action`: `"diff" | "apply" | "discard"`
  - `conversation_id`: target child conversation ID.
- Resolution: queries `session.conversations().list()` for `conversation_id` and verifies `metadata["isolatedWorktree"] == true` and `metadata["cwd"]` resolves inside `$GROW_HOME/state/worktrees/` (fail-closed — model cannot forge arbitrary paths).
- Execution:
  - `diff`: runs `git -C <wt> status --short` and `git -C <wt> diff HEAD --stat` (plus diff preview bounded to 32 KiB).
  - `apply`:
    1. Captures Stage 4 shadow-git baseline `gate.file_snapshots.lock().capture_point_if_missing(latest_safe_point)` on `base_cwd`.
    2. Applies tracked changes (`git -C <wt> diff --binary HEAD` -> `git -C <base_cwd> apply --3way --whitespace=nowarn`) and copies untracked non-ignored files (`git -C <wt> ls-files --others --exclude-standard -z`) with symlink-safe, boundary-checked writes.
    3. On conflict or apply error: returns structured error leaving `<wt>` intact for conflict resolution.
    4. On success: removes the child worktree via `worktree::remove_isolated_worktree(&wt)`.
  - `discard`: removes the child worktree cleanly without mutating `base_cwd`.

## 3. Multi-Subagent Foundation Fixes
- **Retention & Pool Cap**:
  - `controller.rs::build_solaris_profiles`: set `root_opts.delegation.default_retention = None`, `max_active_children = 16`, and set `RetentionPolicy::Ephemeral` on read-only subagent profiles so completed explorations auto-close and never exhaust child slots.
- **Worktree Escape Fence & Fail-Closed Spawn**:
  - `tools.rs::wrap_native_tool`: when `effective_cwd != base_cwd` and `is_file_edit_tool(&tool_name)`, validate every target path resolves inside canonical `effective_cwd`; reject any target outside `effective_cwd` with `403 worktree-escape-denied`.
  - `build_spawn_resolver`: when `should_isolate` is true inside a git repository (`find_git_root_from_path(&parent_cwd).is_ok()`), propagate `create_isolated_worktree` errors as `500 worktree-creation-failed` instead of silently falling back to `parent_cwd`.
  - Subagent prompt appends a worktree reminder when `isolate_worktree == true`.
- **Interaction Queue, `ask_user` Schema & Provenance**:
  - `pager/src/app/runtime_handler.rs::parse_ask_user_questions`: parse Solaris native `{ "question": str, "options"?: [str | {label, description}], "multiSelect"?: bool }` before falling back.
  - Add `question_queue: VecDeque<QuestionViewState>` on `AgentView` so concurrent `AskUser` prompts queue cleanly and advance on completion/cancel without overwriting or fabricating answers.
  - Call `ensure_child_subagent` on `InteractionRequested` before building `PermissionViewState`, and render `[1/N pending]` in `PermissionView` when `permission_queue.len() > 1`.
- **Tool Progress & DraftQueue Images**:
  - Track `call_conversations: RwLock<HashMap<String, String>>` in `LiveToolGateState` so `BashOutputChunk` emits the real `conversation_id`.
  - Preserve `ContentPart::Image` as `DraftAttachment` in `DraftQueue` and reconstruct `ContentPart::Image` on drain/interject.
- **Lightweight Subagent Steer + Read-Only Tree TaskBoard**:
  - Add `RuntimeController::steer_conversation_for(session_id, conversation_id, text)` sending `Directive("steer", [message])` directly to `conversation_id` (no `set_foreground`, no journal focus churn).
  - Track child `TaskBoardUpdated` lists per subagent in `AgentSession` and render a compact read-only tree summary under `TodoPane` / `tasks_block_text`.
