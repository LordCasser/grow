# Design: Behavior Guards and Lifecycle Projections

## Architecture

### 1. Behavior Guards & Monotonic `BehaviorAvailability`
- `ActiveSessionState` holds shared `behavior: Arc<RwLock<BehaviorId>>`, `active_workflow_runs: Arc<AtomicUsize>`, and `behavior_availability_revision: Arc<AtomicU64>`.
- `presets::build_behavior_availability(revision, current, active_workflow_running, pending_plan_approval)` produces the authoritative `BehaviorAvailability`:
  - When `pending_plan_approval` is true, every Behavior other than `Plan` is `Unavailable` (`"Resolve or cancel the pending Plan approval before switching behavior"`).
  - When `active_workflow_running` is true, Behaviors owning a special runtime (`Plan`, `Goal`) are `Unavailable` (`"Stop or finish the active workflow run before switching to Plan/Goal"`).
- `next_behavior_availability` allocates the revision via `fetch_add(1, AcqRel) + 1` **before** reading `behavior`, `active_workflow_runs`, and pending `plan_approval` interactions, satisfying the revision-monotonicity invariant in `behavior-goal`.
- `switch_behavior_with_watermark` validates both guards under `control_mutex` before staging/committing; `commit_control_updates_locked` also rechecks guards for non-override transitions, pauses an `Active` `GoalState` when leaving `BehaviorId::Goal` (`cur_behavior == Goal && next_behavior != Goal`), persists `meta.goal_state`, and emits `GoalUpdated`, `BehaviorChanged`, and `BehaviorAvailabilityChanged`.
- `SessionRuntimeSnapshot` carries `behavior_availability: Option<BehaviorAvailability>`, and `RuntimeEvent::BehaviorAvailabilityChanged(BehaviorAvailability)` carries live updates.
- Pager's `ToolCallTracker::apply_behavior_availability` accepts a projection only when `availability.revision > current.revision` (or when none is cached). `RuntimeEvent::BehaviorChanged` no longer resets availability to a revision-0 all-Available stub.

### 2. Goal Lifecycle Synchronization & Slash Error Surfacing
- `execute_goal_slash_for`:
  - `set` and `resume|restart` switch to `BehaviorId::Goal` first (propagating guard errors so invalid transitions do not mutate `GoalState`), then persist `GoalState`, and if `!is_root_conversation_active(&state.session)` and no pending `main` interaction exists, wake `main` via `session.post_event(PostEventOptions::new("goal", ...).with_wake("always"))`.
- `spawn_goal_command_driver`:
  - `GoalCommand::Create` checks workflow and pending-plan guards, updates `goal_state`, switches `behavior` / `workflow_admitted_behavior` / `meta.behavior` to `BehaviorId::Goal` when needed, and emits `BehaviorChanged`, `BehaviorAvailabilityChanged`, and `GoalUpdated`.
- Pager `TaskResult::SlashCommandExecuted` extracts `error.data.as_ref().and_then(Value::as_str)` before falling back to `error.to_string()`, surfacing exact runtime rejection messages for `/goal` and `/workflow`.

### 3. Workflow Settlement Convergence
- `workflow_host::spawn_workflow_command_driver` accepts `active_workflow_runs: Arc<AtomicUsize>` and an availability-publisher callback `Arc<dyn Fn() + Send + Sync>`.
- Each active execution holds an `ActiveRunSlot` (`Arc<AtomicBool>` + `Arc<AtomicUsize>`) with RAII `Drop` release and single-release `release()` method.
  - Starting or resuming a run increments `active_workflow_runs` once and publishes `BehaviorAvailabilityChanged`. Resuming an already-running run is rejected.
  - `ControlRun::{Pause, Stop}` cancels the token, releases the slot once, emits `RuntimeEvent::WorkflowSettled`, and publishes `BehaviorAvailabilityChanged`.
  - Natural completion/failure/pause/cancel inside `spawn_workflow_execution` releases the slot once; only the owner that wins `slot.release()` emits `WorkflowSettled` and publishes `BehaviorAvailabilityChanged`, avoiding double-decrements or status races.
- Pager handles `RuntimeEvent::WorkflowSettled` by normalizing status (`"complete"`, `"failed"`, `"cancelled"`, `"user_paused"`, `"awaiting_user"`, `"budget_limited"`), settling running phases, updating `WorkflowRunSnapshot` & `WorkflowBlock`, and calling `scrollback.finish_running(entry_id)`.

### 4. Persistent Subagent Turn Convergence
- `SubagentInfo::from_runtime_entry` treats `lifecycle == "idle"` as `finished = true` with `status = Some("completed")`.
- Pager's `RuntimeEvent::TurnCompleted` for non-main conversations marks the child finished (`finished = true`, `status = Some("completed")`, `activity_label = None`), emits `SubagentBlock::completed`, and finalizes the child view.
- `RuntimeEvent::ConversationPhaseChanged` for non-main conversations also settles `lifecycle == "idle"` if `!info.finished` (emitting `SubagentBlock::completed` only if the child actually ran a turn so initial creation never produces spurious completion blocks).
- `RuntimeEvent::TurnStarted` resets `finished = false`, `status = None`, `error = None`, and increments `turns`, so persistent subagents resumed via `send_agent` smoothly re-enter running state and converge again upon completion.
