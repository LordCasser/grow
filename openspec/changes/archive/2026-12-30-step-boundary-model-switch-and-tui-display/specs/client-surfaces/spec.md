## MODIFIED Requirements

### Requirement: Pre-session and mid-turn model switches provide immediate visible feedback
When an `AgentView` has no bound `session_id` yet (`session_id.is_none()`), selecting a model or effort via `Pick model`, `/model`, or `/effort` SHALL record `deferred_model_switch`, display immediate toast feedback (noting project-directory selection when the project picker is open), project the selected model/effort into the pre-session prompt footer, context-window fallback, and `Pick model` / `Pick reasoning effort` current markers, and propagate the selected model into project-picker session creation. When a bound session (`session_id.is_some()`) receives a changed model/effort switch while a turn is running, Pager SHALL preserve committed `session.models.current` until authoritative `RuntimeEvent::ModelChanged` arrives while persistently displaying the pending transition in BOTH Full TUI and Minimal TUI:
- the prompt footer model label SHALL render `<committed> → <target>` (or `<model> (<from> → <to>)` for effort-only switches) until `RuntimeEvent::ModelChanged` settles it to `<target>`;
- the turn-status `control_status` slot (`live_status`) SHALL surface the pending control summary (e.g. `model → <target> (next step)`) whenever no higher-priority live feedback (`recap`/`compaction`/`worktree`/`doctor`) is active;
- an immediate toast SHALL notify that the switch takes effect at the next step (`"Model switching at next step: …"`), and once `RuntimeEvent::ModelChanged` resolves a pending mid-turn switch, Pager SHALL clear the transition marker and show a confirmation toast (`"✓ Model switched: …"`).

#### Scenario: Model selected before session creation updates pre-session display and shows toast
- **WHEN** `Action::SwitchModel` is dispatched for an agent whose `session_id` is `None`
- **THEN** `deferred_model_switch` stores the selection, the pre-session display projection (`models_for_display`) and command pickers reflect the selected model and effort immediately, and a visible toast confirms the queued selection

#### Scenario: Model selected while project picker is open carries into CreateSession
- **WHEN** the user selects a model while `pending_project_create` is active and then confirms a project directory
- **THEN** `Effect::CreateSession` receives the selected `model_id` (and retains any explicit effort in `deferred_model_switch` for post-create application)

#### Scenario: Model switch during an active turn shows queued toast without mutating committed model
- **WHEN** `Action::SwitchModel` or `Action::PatchEffort` requests a different model or effort while a bound session has a turn running
- **THEN** `session.models.current` remains at the committed model until `RuntimeEvent::ModelChanged`, the Full TUI and Minimal TUI prompt footer renders the `<committed> → <target>` transition, `live_status` renders `model → <target> (next step)` in the running turn-status row, and a next-step toast notifies the user

#### Scenario: Mid-turn ModelChanged settles persistent footer transition and confirms switch
- **WHEN** `RuntimeEvent::ModelChanged` arrives while a turn is running and resolves the pending mid-turn sampling control
- **THEN** the prompt footer settles to `<target>`, `live_status` clears the model transition, and a confirmation toast (`"✓ Model switched: …"`) confirms the switch took effect
