//! Terminal-free in-process contract test harness wiring the real
//! `AppView ↔ dispatch ↔ effects ↔ RuntimeController ↔ runtime_handler` loop.
//!
//! Exposed strictly for integration tests under `crates/codegen/pager/tests/`
//! so cross-layer protocol invariants execute by default under `cargo test -p pager`
//! without PTYs, terminal backends, or widening visibility on internal `app/` modules.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Once};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use grow_runtime::events::{RuntimeEventReceiver, RuntimeRecvError};
use grow_runtime::{RuntimeConfig, RuntimeController, RuntimeEventEnvelope};
use tempfile::TempDir;
use tokio::task::JoinSet;

use crate::app::actions::{Action, Effect, TaskResult};
use crate::app::agent_view::{AgentView, PromptMode};
use crate::app::root::dispatch;
use crate::app::root::effects;
use crate::app::root::{ActiveView, AppView, InputOutcome};
use crate::app::runtime_handler;
use crate::app::session::AgentState;
use crate::local_drafts::LocalDraftRuntime;
use crate::scrollback::block::RenderBlock;
use crate::scrollback::blocks::SessionEvent;
use crate::slash::mru::SlashMru;

static INSTALL_TLS_ONCE: Once = Once::new();

fn prime_default_appearance_for_thread() {
    INSTALL_TLS_ONCE.call_once(|| {
        diagnostics::tls::install_ring_provider_once();
    });
    let ui = client_support::ui_config::UiConfig::default();
    let empty = toml::Value::Table(toml::map::Map::new());
    crate::appearance::cache::prime_from_toml(&ui, &empty);
}

/// Observable summary of a rendered `UserPrompt` scrollback block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedUserPrompt {
    pub message_id: Option<String>,
    pub text: String,
    pub is_interjection: bool,
}

/// Observable summary of a rendered `SessionEvent::TurnCompleted` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedTurnCompleted {
    pub prompt_id: Option<String>,
    pub elapsed: Option<Duration>,
}

/// Observable summary of the front pending tool-approval overlay.
#[derive(Debug, Clone)]
pub struct PendingPermissionSummary {
    pub title: String,
    pub description: Vec<String>,
    pub allow_once_option_id: Option<crate::event_model::PermissionOptionId>,
    pub reject_once_option_id: Option<crate::event_model::PermissionOptionId>,
}

/// In-process driver connecting a real `AppView` to a real `RuntimeController`
/// (backed by a caller-supplied mock `solaris_agent::Protocol`).
pub struct ContractHarness {
    _workspace_dir: TempDir,
    _grow_home_dir: TempDir,
    app: AppView,
    tasks: JoinSet<TaskResult>,
    runtime_rx: RuntimeEventReceiver,
    runtime_closed: bool,
    recorded_events: Vec<RuntimeEventEnvelope>,
}

impl ContractHarness {
    /// Construct an isolated harness with temporary `workspace` and `grow_home`
    /// directories and zero disk coupling to `~/.grow`.
    pub fn new(
        config: RuntimeConfig,
        protocol: Arc<dyn solaris_agent::Protocol>,
    ) -> Self {
        prime_default_appearance_for_thread();
        let workspace_dir = tempfile::tempdir().expect("create contract test workspace");
        let grow_home_dir = tempfile::tempdir().expect("create contract test grow_home");

        let permission_mode = config.permission_mode;
        let runtime = RuntimeController::new(
            workspace_dir.path().to_path_buf(),
            Some(grow_home_dir.path().to_path_buf()),
            config,
            Some(protocol),
        );
        let runtime_rx = runtime.subscribe();
        let models = runtime_handler::model_state_from_runtime_config(&runtime.config_snapshot());

        let mut app = AppView::new(runtime, models, Vec::new());
        app.leader_mode = false;
        app.cwd = workspace_dir.path().to_path_buf();
        app.cwd_has_git_ancestor = false;
        app.project_picker_shown = true;
        app.project_picker_disabled = true;
        app.default_permission_mode = permission_mode;
        app.permission_mode_from_soft_default = false;
        app.slash_mru = Rc::new(RefCell::new(SlashMru::new_in_memory()));
        app.local_drafts = LocalDraftRuntime::with_test_root(grow_home_dir.path().join("local-drafts"));

        Self {
            _workspace_dir: workspace_dir,
            _grow_home_dir: grow_home_dir,
            app,
            tasks: JoinSet::new(),
            runtime_rx,
            runtime_closed: false,
            recorded_events: Vec::new(),
        }
    }

    pub fn workspace_path(&self) -> &Path {
        self._workspace_dir.path()
    }

    pub fn runtime(&self) -> &Arc<RuntimeController> {
        &self.app.runtime
    }

    /// Create and bind a real session through `Action::NewSession` ->
    /// `Effect::CreateSession` -> `RuntimeController::new_session` ->
    /// `TaskResult::SessionCreated`.
    pub async fn new_session(&mut self) -> String {
        self.dispatch(Action::NewSession);
        self.pump_until(Duration::from_secs(5), |h| {
            h.try_session_id().is_some() && !h.has_pending_tasks()
        })
        .await;
        self.session_id()
    }

    /// Dispatch a synchronous [`Action`] through real `dispatch::dispatch` and
    /// spawn all resulting effects (plus any `app.pending_effects`) into the task set.
    pub fn dispatch(&mut self, action: Action) {
        let effs = dispatch::dispatch(action, &mut self.app);
        self.enqueue_effects(effs);
        self.flush_pending_effects();
        self.sync_active_queue_pane();
    }

    /// Drive a real terminal [`KeyEvent`] through `AppView::handle_input` just
    /// like `event_loop.rs`, dispatching any resulting actions and effects.
    pub fn dispatch_key(&mut self, key: KeyEvent) {
        let ev = Event::Key(key);
        match self.app.handle_input(&ev) {
            InputOutcome::Action(action) => {
                let effs = dispatch::dispatch(action, &mut self.app);
                self.enqueue_effects(effs);
            }
            InputOutcome::ActionThenForward(action) => {
                let effs = dispatch::dispatch_before_forward(action, &mut self.app);
                self.enqueue_effects(effs);
                if let InputOutcome::Action(follow_up) = self.app.handle_input(&ev) {
                    let effs = dispatch::dispatch(follow_up, &mut self.app);
                    self.enqueue_effects(effs);
                }
            }
            InputOutcome::ActionPair(first, second) => {
                let effs = dispatch::dispatch(first, &mut self.app);
                self.enqueue_effects(effs);
                let effs = dispatch::dispatch(second, &mut self.app);
                self.enqueue_effects(effs);
            }
            InputOutcome::Changed
            | InputOutcome::Unchanged
            | InputOutcome::ArmPending { .. } => {}
        }
        self.flush_pending_effects();
        self.sync_active_queue_pane();
    }

    /// Convenience helper for sending a plain keypress (`KeyEventKind::Press`).
    pub fn press_key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.dispatch_key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
    }

    /// Inject a [`RuntimeEventEnvelope`] directly into `runtime_handler::handle_runtime_event`
    /// and flush any resulting `app.pending_effects`.
    pub fn inject_runtime_event(&mut self, envelope: RuntimeEventEnvelope) -> bool {
        let changed = runtime_handler::handle_runtime_event(envelope.clone(), &mut self.app);
        self.recorded_events.push(envelope);
        self.flush_pending_effects();
        changed
    }

    /// Pump a single completion from either the spawned `effects` task set or
    /// the live `RuntimeController` event stream. Returns `false` if `timeout`
    /// elapsed without progress.
    pub async fn pump_once(&mut self, timeout: Duration) -> bool {
        self.flush_pending_effects();
        let sleep = tokio::time::sleep(timeout);
        tokio::pin!(sleep);

        enum StepOutcome {
            Task(Result<TaskResult, tokio::task::JoinError>),
            Runtime(Result<RuntimeEventEnvelope, RuntimeRecvError>),
            Timeout,
        }

        let tasks_active = !self.tasks.is_empty();
        let runtime_open = !self.runtime_closed;
        let outcome = {
            let tasks = &mut self.tasks;
            let runtime_rx = &mut self.runtime_rx;
            tokio::select! {
                Some(join_result) = tasks.join_next(), if tasks_active => {
                    StepOutcome::Task(join_result)
                }
                ev_res = runtime_rx.recv(), if runtime_open => {
                    StepOutcome::Runtime(ev_res)
                }
                () = &mut sleep => StepOutcome::Timeout,
            }
        };

        match outcome {
            StepOutcome::Task(join_result) => {
                match join_result {
                    Ok(result) => {
                        let effs = dispatch::dispatch(Action::TaskComplete(result), &mut self.app);
                        self.enqueue_effects(effs);
                        self.flush_pending_effects();
                    }
                    Err(err) if !err.is_cancelled() => {
                        panic!("contract harness effect task panicked: {err}");
                    }
                    Err(_) => {}
                }
                true
            }
            StepOutcome::Runtime(Ok(ev)) => {
                let _ = runtime_handler::handle_runtime_event(ev.clone(), &mut self.app);
                self.recorded_events.push(ev);
                self.flush_pending_effects();
                true
            }
            StepOutcome::Runtime(Err(RuntimeRecvError::Lagged(skipped))) => {
                panic!(
                    "ContractHarness lagged by {skipped} runtime events\n{}",
                    self.diagnostic_summary()
                );
            }
            StepOutcome::Runtime(Err(RuntimeRecvError::Closed)) => {
                self.runtime_closed = true;
                false
            }
            StepOutcome::Timeout => false,
        }
    }

    /// Pump tasks and runtime events until `pred(self)` returns `true`, or
    /// panic with a detailed state dump if `timeout` expires.
    pub async fn pump_until(
        &mut self,
        timeout: Duration,
        mut pred: impl FnMut(&Self) -> bool,
    ) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            self.flush_pending_effects();
            if pred(self) {
                return;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                panic!(
                    "ContractHarness::pump_until timed out after {timeout:?}\n{}",
                    self.diagnostic_summary()
                );
            }
            let step = remaining.min(Duration::from_millis(25));
            let _ = self.pump_once(step).await;
        }
    }

    /// Pump tasks and runtime events for a fixed bounded duration (useful for
    /// verifying negative invariants such as no premature steer or no ghost event).
    pub async fn pump_for(&mut self, duration: Duration) {
        let deadline = tokio::time::Instant::now() + duration;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            if !self.pump_once(remaining).await {
                break;
            }
        }
    }

    pub fn has_pending_tasks(&self) -> bool {
        !self.tasks.is_empty()
    }

    pub fn try_session_id(&self) -> Option<String> {
        self.app
            .active_agent()
            .and_then(|a| a.session.session_id.as_ref().map(|s| s.0.to_string()))
    }

    pub fn session_id(&self) -> String {
        self.try_session_id().expect("active agent has bound session_id")
    }

    pub fn active_agent(&self) -> &AgentView {
        self.app.active_agent().expect("active agent view exists")
    }

    pub fn active_agent_mut(&mut self) -> &mut AgentView {
        let ActiveView::Agent(id) = self.app.active_view else {
            panic!("active view is not Agent: {:?}", self.app.active_view);
        };
        self.app
            .agents
            .get_mut(&id)
            .expect("active agent entry exists")
    }

    pub fn agent_state(&self) -> AgentState {
        self.active_agent().session.state.clone()
    }

    pub fn is_idle(&self) -> bool {
        self.active_agent().session.state.is_idle()
    }

    pub fn is_turn_running(&self) -> bool {
        self.active_agent().session.state.is_turn_running()
    }

    pub fn is_turn_submitting(&self) -> bool {
        self.active_agent().session.state.is_turn_submitting()
    }

    pub fn is_editing_queued(&self) -> bool {
        matches!(
            self.active_agent().prompt_mode,
            PromptMode::EditingQueued { .. }
        )
    }

    pub fn composer_text(&self) -> String {
        self.active_agent().prompt.text().to_owned()
    }

    pub fn set_composer_text(&mut self, text: &str) {
        self.active_agent_mut().prompt.set_text(text);
    }

    pub fn behavior(&self) -> grow_runtime::BehaviorId {
        self.active_agent().session.behavior_mode
    }

    pub fn prompt_model_label(&self, show_provider: bool) -> Option<String> {
        self.active_agent().session.prompt_model_label(show_provider)
    }

    pub fn live_status(&self, width: usize) -> Option<String> {
        self.active_agent().session.live_status(width)
    }

    pub fn active_toast(&self) -> Option<String> {
        self.active_agent()
            .toast
            .as_ref()
            .map(|(t, _)| t.as_str().to_owned())
    }

    pub fn rewind_phase(&self) -> Option<&crate::views::rewind::RewindPhase> {
        self.active_agent().rewind_state.as_ref().map(|r| &r.phase)
    }

    pub fn has_rewind_points(&self) -> bool {
        self.active_agent().rewind_points.is_some()
    }

    /// Return the number of visible rows currently rendered in QueuePane.
    pub fn queue_pane_len(&self) -> usize {
        self.active_agent().queue.entry_ids().len()
    }

    /// Focus QueuePane via the real `Ctrl+;` keyboard shortcut if not already focused,
    /// ensuring the first row is selected.
    pub fn focus_queue_pane(&mut self) {
        self.active_agent_mut().sync_queue_pane();
        if !self.active_agent().queue.overlay.focused {
            self.press_key(KeyCode::Char(';'), KeyModifiers::CONTROL);
        }
        let first_id = self.active_agent().queue.entry_ids().first().copied();
        if let Some(row_id) = first_id {
            self.active_agent_mut().queue.list_state.select_by_id(row_id);
        }
    }

    /// Return rendered `UserPrompt` blocks from scrollback in display order.
    pub fn user_prompts(&self) -> Vec<RenderedUserPrompt> {
        self.active_agent()
            .scrollback
            .iter_entries()
            .filter_map(|(_, entry)| match &entry.block {
                RenderBlock::UserPrompt(block) => Some(RenderedUserPrompt {
                    message_id: block.message_id.clone(),
                    text: block.text.clone(),
                    is_interjection: block.is_interjection,
                }),
                _ => None,
            })
            .collect()
    }

    /// Return rendered `AgentMessage` text blocks from scrollback in display order.
    pub fn assistant_texts(&self) -> Vec<String> {
        self.active_agent()
            .scrollback
            .iter_entries()
            .filter_map(|(_, entry)| match &entry.block {
                RenderBlock::AgentMessage(block) => Some(block.text()),
                _ => None,
            })
            .collect()
    }

    /// Return rendered `SessionEvent::TurnCompleted` blocks in display order.
    pub fn turn_completed_blocks(&self) -> Vec<RenderedTurnCompleted> {
        self.active_agent()
            .scrollback
            .iter_entries()
            .filter_map(|(_, entry)| match &entry.block {
                RenderBlock::SessionEvent(block) => match &block.event {
                    SessionEvent::TurnCompleted { elapsed, .. } => Some(RenderedTurnCompleted {
                        prompt_id: block.prompt_id.clone(),
                        elapsed: *elapsed,
                    }),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    /// Count rendered `SessionEvent::TurnCancelled` blocks in scrollback.
    pub fn turn_cancelled_count(&self) -> usize {
        self.active_agent()
            .scrollback
            .iter_entries()
            .filter(|(_, entry)| {
                matches!(
                    &entry.block,
                    RenderBlock::SessionEvent(block)
                        if matches!(block.event, SessionEvent::TurnCancelled { .. })
                )
            })
            .count()
    }

    /// Inspect the front pending permission approval view, if any.
    pub fn pending_permission(&self) -> Option<PendingPermissionSummary> {
        let perm = self.active_agent().permission_queue.front()?;
        let allow_once_option_id = perm
            .options
            .iter()
            .find(|o| o.kind == crate::event_model::PermissionOptionKind::AllowOnce)
            .map(|o| o.option_id.clone());
        let reject_once_option_id = perm
            .options
            .iter()
            .find(|o| o.kind == crate::event_model::PermissionOptionKind::RejectOnce)
            .map(|o| o.option_id.clone());
        Some(PendingPermissionSummary {
            title: perm.title.clone(),
            description: perm.description.clone(),
            allow_once_option_id,
            reject_once_option_id,
        })
    }

    pub fn recorded_events(&self) -> &[RuntimeEventEnvelope] {
        &self.recorded_events
    }

    pub fn clear_recorded_events(&mut self) {
        self.recorded_events.clear();
    }

    /// Cleanly shut down the underlying `RuntimeController` and abort remaining
    /// background harness tasks.
    pub async fn shutdown(mut self) {
        self.tasks.abort_all();
        while self.tasks.join_next().await.is_some() {}
        self.app.runtime.shutdown().await;
    }

    fn flush_pending_effects(&mut self) {
        while !self.app.pending_effects.is_empty() {
            let pending = std::mem::take(&mut self.app.pending_effects);
            self.enqueue_effects(pending);
        }
    }

    fn sync_active_queue_pane(&mut self) {
        if let ActiveView::Agent(id) = self.app.active_view
            && let Some(agent) = self.app.agents.get_mut(&id)
        {
            agent.sync_queue_pane();
        }
    }

    fn enqueue_effects(&mut self, effs: Vec<Effect>) {
        let flags = effects::SessionFlags {
            agent_override: self.app.agent_override.clone(),
            permission_mode: dispatch::inherit_permission_mode(&self.app),
        };
        for eff in effs {
            let eff = match eff {
                Effect::ReadyInputIntent { send } => *send,
                eff => {
                    if let Some((agent_id, session_id, prompt_id, expected_turn_id)) = eff
                        .prompt_rpc_identity()
                        .map(|(agent, session, prompt, route)| {
                            (
                                agent,
                                session.clone(),
                                prompt.to_owned(),
                                route.map(str::to_owned),
                            )
                        })
                    {
                        let image_input = matches!(
                            &eff,
                            Effect::SendPromptBlocks { images, .. }
                                | Effect::SendInterject { images, .. }
                                if !images.is_empty()
                        );
                        if image_input {
                            self.app.mark_input_ram_only(agent_id, prompt_id.clone());
                        }
                        let binding_epoch = self
                            .app
                            .agents
                            .get(&agent_id)
                            .map(|agent| agent.session_binding_epoch)
                            .unwrap_or_default();
                        let checkpoint = self.app.checkpoint_input_intent(
                            agent_id,
                            prompt_id.clone(),
                            expected_turn_id,
                            eff.checkpoint_fallback(),
                        );
                        self.tasks.spawn(async move {
                            let result = match checkpoint {
                                Ok(done) => done
                                    .await
                                    .map_err(|error| error.to_string())
                                    .and_then(|result| result.map_err(|error| error.to_string())),
                                Err(error) => Err(error.to_string()),
                            };
                            TaskResult::InputIntentCheckpointed {
                                agent_id,
                                session_id,
                                binding_epoch,
                                prompt_id,
                                send: Box::new(eff),
                                result,
                            }
                        });
                        continue;
                    }
                    eff
                }
            };
            self.app.transfer_local_draft_ownership(&eff);
            let (_quit, _meta) =
                effects::execute(eff, &mut self.tasks, &self.app.runtime, &self.app.cwd, &flags);
        }
    }

    fn diagnostic_summary(&self) -> String {
        let sid = self.try_session_id();
        let state = self
            .app
            .active_agent()
            .map(|a| format!("{:?}", a.session.state))
            .unwrap_or_else(|| "<no-agent>".to_owned());
        let prompts = self
            .app
            .active_agent()
            .map(|_| self.user_prompts())
            .unwrap_or_default();
        let completed = self
            .app
            .active_agent()
            .map(|_| self.turn_completed_blocks())
            .unwrap_or_default();
        let events: Vec<&'static str> = self
            .recorded_events
            .iter()
            .map(|e| runtime_event_label(&e.event))
            .collect();
        let extra = self
            .app
            .active_agent()
            .map(|a| {
                format!(
                    "pane={:?} editing={} queue_vis={} queue_foc={} queue_len={} composer={:?} toast={:?}",
                    a.active_pane,
                    matches!(a.prompt_mode, PromptMode::EditingQueued { .. }),
                    a.queue.is_visible(),
                    a.queue.overlay.focused,
                    a.queue.entry_ids().len(),
                    a.prompt.text(),
                    a.toast.as_ref().map(|t| t.0.message.as_str()),
                )
            })
            .unwrap_or_default();
        format!(
            "session_id={sid:?} state={state} {extra} pending_tasks={} user_prompts={prompts:?} turn_completed={completed:?} recent_events={events:?}",
            self.tasks.len(),
        )
    }
}

fn runtime_event_label(ev: &grow_runtime::RuntimeEvent) -> &'static str {
    use grow_runtime::RuntimeEvent;
    match ev {
        RuntimeEvent::Snapshot(_) => "Snapshot",
        RuntimeEvent::TurnStarted { .. } => "TurnStarted",
        RuntimeEvent::TurnCompleted { .. } => "TurnCompleted",
        RuntimeEvent::TurnFailed { .. } => "TurnFailed",
        RuntimeEvent::TurnCancelled { .. } => "TurnCancelled",
        RuntimeEvent::TextDelta { .. } => "TextDelta",
        RuntimeEvent::ReasoningDelta { .. } => "ReasoningDelta",
        RuntimeEvent::QueueUpdated(_) => "QueueUpdated",
        RuntimeEvent::UserPromptAccepted { .. } => "UserPromptAccepted",
        RuntimeEvent::ToolCallState { .. } => "ToolCallState",
        RuntimeEvent::InteractionRequested(_) => "InteractionRequested",
        RuntimeEvent::InteractionSettled { .. } => "InteractionSettled",
        RuntimeEvent::BehaviorChanged { .. } => "BehaviorChanged",
        RuntimeEvent::AgentChanged { .. } => "AgentChanged",
        RuntimeEvent::ModelChanged { .. } => "ModelChanged",
        _ => "Other",
    }
}
