# Design — Modernize Grow v3 Slash Commands & Remove Memory Subsystem

## 1. Solaris v3 Runtime Capability & Command Wiring (P0)

### 1.1 `SessionRuntimeSnapshot` & `Effect::RefreshAvailableCommands`
- Add `#[serde(default)] pub available_tools: Vec<String>` to `grow_runtime::SessionRuntimeSnapshot`, populated in `build_runtime_snapshot` from the session's active tool list (`active_session_tools_for` / `effective_tools_for_agent_and_behavior`).
- Add `RuntimeController::list_workflows_for(&self, session_id: Option<&str>) -> Vec<DiscoveredWorkflow>` returning discovered workflows for the session's `cwd`.
- In `pager::app::runtime_handler::apply_snapshot_to_agent`:
  - Set `agent.session.available_tools = Some(snap.available_tools.iter().cloned().collect())` when `!snap.available_tools.is_empty()` (enabling `/loop` whenever `scheduler_create` is active).
  - Set `agent.session.tracker.set_behavior_availability(...)` with Solaris v3's supported behaviors (`Normal`, `Clarify`, `Plan`, `Workflow`, `Goal`) and `current = snap.behavior`.
  - Call `refresh_workflow_run_capabilities(agent)`.
- In `Effect::RefreshAvailableCommands`:
  - Fetch `rt.list_skills_with_overrides_for(sid)`, `rt.list_workflows_for(sid)`, and `rt.active_session_tools_for(sid)`.
  - Project enabled `user_invocable` skills and discovered workflows into `Vec<acp::AvailableCommand>` carrying `commandKind: "action"`, `commandSource: "skill" | "workflow"`, and skill scope/path metadata.
  - Return both `commands` and `tools: Option<Vec<String>>` in `TaskResult::AvailableCommandsRefreshed`, updating `agent.session.available_commands`, `agent.session.available_tools`, and `refresh_workflow_run_capabilities(agent)`.
  - On `RuntimeEvent::SkillsUpdated`, immediately project the updated enabled `user_invocable` skills into `agent.session.available_commands` (preserving workflow entries) so skill reloads reflect in `/` completion without requiring a reconnect.

### 1.2 Host Command Execution (`/goal` and `/workflow`)
- Persist `workflow_tx: mpsc::UnboundedSender<WorkflowEnvelope>` on `ActiveSessionState` in `crates/grow-runtime/src/controller.rs`.
- Add `RuntimeController::execute_workflow_slash_for(&self, session_id: Option<&str>, args: &str) -> anyhow::Result<String>`:
  - `pause <run>` / `resume <run>` / `stop <run>` → sends `WorkflowToolInput::ControlRun { run_handle, action }` via `state.workflow_tx`.
  - `run <name> [args]` or `<name> [args]` → resolves definition via `WorkflowToolInput::Search` / `discover_workflows` and sends `WorkflowToolInput::Run` via `state.workflow_tx`.
- Add `RuntimeController::execute_goal_slash_for(&self, session_id: Option<&str>, args: &str) -> anyhow::Result<String>`:
  - `set <objective>` → creates active `GoalState` via `set_goal_for` and switches behavior to `Goal`.
  - `edit <objective>` → updates objective on existing `GoalState` (errors if none exists).
  - `budget <tokens|none>` → updates `token_budget` on existing `GoalState`.
  - `pause` → pauses existing `GoalState` via `set_goal_for`.
  - `resume` / `restart` → reactivates existing `GoalState` via `set_goal_for`.
  - `clear` → clears `GoalState` via `set_goal_for(sid, None)`.
  - `status` (or empty) → returns formatted current goal status or `"No active Goal in this session."`.
- In `Effect::ExecuteSlashCommand`:
  - Strip leading `/` and split `(cmd, rest)`.
  - Dispatch `"goal"` → `rt.execute_goal_slash_for(sid, rest)` and `"workflow"` / `"workflow-run"` → `rt.execute_workflow_slash_for(sid, rest)`.
  - Return `acp::Error::method_not_found()` for unrecognized commands (never `_ => None`).
  - Carry `receipt: Option<String>` in `TaskResult::SlashCommandExecuted` so successful host commands emit a clean `NoticeBlock::typed(NoticeTone::Success, NoticeCategory::Command, msg, None)`.

### 1.3 Trajectory Session Binding & Extensions Gating
- `Effect::LaunchTrajectory` passes `Some(session_id.0.as_ref())` to `rt.start_trajectory_viewer_for`.
- `Action::OpenExtensionsModal` is no longer blanket-blocked by `disable_plugins`; MCP and Skills always open cleanly (only the Hooks tab respects hooks availability).

## 2. Complete Memory Subsystem Removal
- Delete `crates/codegen/memory` and remove it from workspace `Cargo.toml`, `crates/grow-runtime/Cargo.toml`, and `crates/codegen/pager/Cargo.toml`.
- Remove memory tools/backend/config/diagnostics/prompts across `tools`, `agent`, `config-types`, `diagnostics`, `grow-runtime`, `pager`, and `cli`:
  - `cli`: remove `Command::Memory` and `--experimental-memory`/`--no-memory`.
  - `grow-runtime`: remove `memory_search`/`memory_get`/`memory_write` tool registration, `remember_note`/`flush_memory`/`dream_memory`/`rewrite_memory_note`, `memory_enabled`/`memory_search`/`GROW_MEMORY`.
  - `pager`: remove `/remember`, `PromptInputMode::Remember`, `memory_cmd.rs`, `views/memory_modal.rs`, `ActiveModal::Memory`, `ActiveModal::RememberNoteReview`, `Action::{OpenMemoryModal, EnterRememberMode, SendRememberNote, SaveRememberNoteFromModal, PersistMemoryFullscreen}`, `Effect::{RewriteMemoryNote, SaveMemoryNote, PersistMemoryFullscreen}`, `TaskResult::{MemoryNoteRewritten, MemoryNoteSaved}`, `pending_memory_browse`, `SessionEvent::MemorySaved`, `ToolCallBlock::MemorySearch`, and `docs/user-guide/13-memory.md`.
  - `tools` / `agent` / `config-types` / `diagnostics`: remove `implementations/memory/`, `types/memory_backend.rs`, `ToolKind::{MemorySearch, MemoryGet}`, `memory_enabled`/`memory_backend`/`<memory>` prompt sections/`AgentDefinition::memory`, `config-types/src/memory.rs`, `diagnostics/src/{memory_events,memory_log}.rs`.

## 3. Converged Slash Command Surface (P1 + P2)
- Remove dead `/release-notes`, `/share`, `/announcements`, SuperGrok `restricted`, `/recap` legacy ACP gate, and ghost catalog entries (`vim`, `chat`, `cloud`).
- Rename `/agents` → `/dashboard`.
- Converge overlapping commands into clean subcommand/arg grammars:
  - `/permission [ask|auto|always-approve]` (removes `/ask`, `/always-approve`, `/auto`)
  - `/behavior [normal|clarify|plan|workflow|goal]` (removes `/normal`, `/clarify`)
  - `/plan [view|<description>]` (removes `/view-plan`)
  - `/goal [set|edit|budget|pause|resume|status|clear]` (new first-class builtin)
  - `/workflow [open|list|run <name> [args]|pause|resume|stop [<run>]|<prompt>]` (removes `/workflows`, `/workflow-run`)
  - `/resume [query|--prompts]` (removes `/history`)
  - `/usage [context|info]` (removes `/context`, `/session-info`)
  - `/extensions [mcps|skills|hooks]` (removes `/mcps`, `/skills`, `/hooks`)
  - `/help [shortcuts]` (removes `/shortcuts`)
  - `/settings` absorbs `/compact-mode`, `/timestamps`, `/vim-mode` (retains `/multiline`)
- Update `docs.rs` (`GROW_DOCS_URL`) and rewrite `docs/user-guide/04-slash-commands.md` to match the final catalog.
