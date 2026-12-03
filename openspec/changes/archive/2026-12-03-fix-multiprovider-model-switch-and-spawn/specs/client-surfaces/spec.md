## ADDED Requirements

### Requirement: Bootstrap model catalog matches runtime ModelInfo schema
Pager SHALL construct its pre-session bootstrap `ModelState` from `RuntimeConfig` using `grow_runtime::types::ModelInfo::from_resolved` so provider/protocol descriptions, context window limits, image modality support, and typed `reasoning_efforts` match session-hydrated catalogs before `SessionCreated`.

#### Scenario: Pre-session Pick model shows provider descriptions and full metadata
- **WHEN** Pager builds bootstrap `ModelState` from `RuntimeConfig` before any session is created
- **THEN** each `ModelInfo` carries `description`, `context_window`, `accepts_images`, and typed `reasoning_efforts` identical to `ModelInfo::from_resolved`

### Requirement: Pre-session and mid-turn model switches provide immediate visible feedback
When an `AgentView` has no bound `session_id` yet (`session_id.is_none()`), selecting a model or effort via `Pick model`, `/model`, or `/effort` SHALL record `deferred_model_switch`, display immediate toast feedback (noting project-directory selection when the project picker is open), project the selected model/effort into the pre-session prompt footer, context-window fallback, and `Pick model` / `Pick reasoning effort` current markers, and propagate the selected model into project-picker session creation. When a bound session (`session_id.is_some()`) receives a changed model/effort switch while a turn is running, Pager SHALL preserve committed-model projection until `RuntimeEvent::ModelChanged` while showing a toast indicating that the switch is queued for the next turn.

#### Scenario: Model selected before session creation updates pre-session display and shows toast
- **WHEN** `Action::SwitchModel` is dispatched for an agent whose `session_id` is `None`
- **THEN** `deferred_model_switch` stores the selection, the pre-session display projection (`models_for_display`) and command pickers reflect the selected model and effort immediately, and a visible toast confirms the queued selection

#### Scenario: Model selected while project picker is open carries into CreateSession
- **WHEN** the user selects a model while `pending_project_create` is active and then confirms a project directory
- **THEN** `Effect::CreateSession` receives the selected `model_id` (and retains any explicit effort in `deferred_model_switch` for post-create application)

#### Scenario: Model switch during an active turn shows queued toast without mutating committed model
- **WHEN** `Action::SwitchModel` requests a different model or effort while a bound session has a turn running
- **THEN** `session.models.current` remains at the committed model until `RuntimeEvent::ModelChanged`, and a toast notifies the user that the switch is queued for the next turn
