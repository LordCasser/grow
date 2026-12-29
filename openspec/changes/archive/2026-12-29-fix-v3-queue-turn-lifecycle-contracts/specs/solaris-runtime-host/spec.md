## ADDED Requirements

### Requirement: Turn lifecycle events carry authoritative prompt identity and enforce first-wins terminal gating
`RuntimeEvent::{TurnStarted, TurnCompleted, TurnFailed, TurnCancelled}` SHALL carry `prompt_id: Option<String>` derived from Solaris `requestId` (`grow.<node>.<seq>.<prompt_id>`) or the local bash turn's `prompt_id`. In Pager, `TurnCompleted`, `TurnFailed`, and `TurnCancelled` for `"main"` SHALL NOT call `ensure_streaming_turn_active` or fabricate completion markers from `Idle` state, and SHALL pass the event's own identity (not self-compared against `current_prompt_id`) into `finalize_turn_from_durable_terminal` so duplicate, late, or cross-turn terminals are ignored by the first-wins gate.

#### Scenario: Duplicate or late TurnCompleted while Idle produces no spurious marker
- **WHEN** `"main"` is already `Idle` (e.g., finalized earlier by the watchdog or a prior terminal) and a late `RuntimeEvent::TurnCompleted` arrives
- **THEN** Pager updates session usage if present without resurrecting the turn or appending a `"Worked for 0.0s"` completion marker

#### Scenario: Old or wake TurnCompleted during TurnSubmitting does not kill the new prompt
- **WHEN** Pager is in `TurnSubmitting` for `prompt_new` and `RuntimeEvent::TurnCompleted` arrives for an older turn `turn_old`
- **THEN** Pager ignores the unrelated terminal, leaving `prompt_new` intact without prematurely closing it or clearing pending interactions

### Requirement: Timeline rewind reconstructs host plan, behavior, and draft queue state
`rewind_session_for_at_head` SHALL reconstruct `gate.retained_plan` via `reconstruct_retained_plan_state`, clear `gate.pending_plan_review`, update `state.plan_approved`, and synchronize `"main"`'s post-rewind `activeBinding` (`model`, `effort`, `behavior`, and active primary agent) into runtime state, persisted metadata, and live `RuntimeEvent` broadcasts. Explicit timeline `/rewind` calls SHALL clear stale `DraftQueue` items and emit `RuntimeEvent::QueueUpdated`, whereas `withdraw_prompt_for` SHALL preserve unrelated queued drafts.

#### Scenario: Rewinding past an approved Plan and Behavior switch restores pre-branch host state
- **WHEN** a session switches from `Normal` to `Plan`, approves a plan (`plan_approved == true`), and then executes `/rewind` to a safe point prior to the switch and plan submission
- **THEN** `state.behavior` returns to `Normal`, `state.plan_approved` resets to `false`, `gate.retained_plan` and `gate.pending_plan_review` are cleared, and `RuntimeEvent::BehaviorChanged` is emitted

### Requirement: Detached background tasks and monitors auto-wake main on natural completion unless already observed or killed
In `spawn_tool_notification_pump`, `ToolNotification::TaskCompleted(snap)` SHALL update `gate.background_tasks` and emit `RuntimeEvent::BackgroundTasksUpdated`, and whenever `!snap.block_waited && !snap.explicitly_killed`, SHALL post a wakeable inbox event (`wake = "always"`) to `"main"` for both normal (`exit_code == 0`) and abnormal (non-zero exit or signal) completions as well as monitor natural exits. Tasks already consumed by a blocking waiter (`block_waited == true`) or explicitly killed (`explicitly_killed == true`) SHALL NOT generate a redundant wake event.

#### Scenario: Background command exiting with code 0 wakes main automatically
- **WHEN** a detached background bash command finishes with `exit_code == Some(0)`, `block_waited == false`, and `explicitly_killed == false`
- **THEN** `grow-runtime` updates `background_tasks`, emits `BackgroundTasksUpdated`, and posts a `wake: "always"` inbox event to `"main"` so the agent resumes automatically

#### Scenario: Blocking wait or explicit kill suppresses redundant completion wake
- **WHEN** a background command finishes with `block_waited == true` or `explicitly_killed == true`
- **THEN** `grow-runtime` updates `background_tasks` and emits `BackgroundTasksUpdated` without posting an inbox wake to `"main"`
