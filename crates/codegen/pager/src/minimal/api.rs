//! Read/render surface consumed by the `pager-minimal` crate.
//!
//! **If you don't work on the minimal (scrollback-native) render mode, you can
//! ignore this file.** It is the *single* seam through which `minimal` reaches
//! into this crate's view model. Its whole reason to exist is to keep every
//! other file's internals `pub(crate)`: minimal lives in a sibling crate, so
//! anything it touches would otherwise have to be widened to `pub` and scattered
//! across the core structs (`AgentView`, the `views::*` widgets, …). Instead we
//! keep those `pub(crate)` and expose exactly what minimal needs as thin `pub`
//! accessors/wrappers *here*.
//!
//! Note: this is the *minimal → pager* direction (minimal reading the pager).
//! The reverse direction (pager dispatching into minimal's renderer) is the
//! fn-pointer seam in [`crate::minimal_hook`], installed by the composition-root
//! binary.
//!
//! Conventions:
//! - Getters take `&AgentView` / `&PromptWidget` and return `Option<&T>` or a
//!   `Copy` value. Mutating access is a `*_mut` accessor or an explicit setter,
//!   added only where minimal actually mutates.
//! - `pub use` cannot re-export a `pub(crate)` item at wider visibility (E0365),
//!   so free helpers are re-exposed as thin `pub fn` wrappers, not re-exports.
//! - Purely-internal DTOs (`DropdownChrome`, `McpServersPickerRows`) are never
//!   named across the crate boundary — the wrappers return their extracted data
//!   (a `Rect`, a tuple of `Vec`s) so those types stay `pub(crate)`.

use std::collections::HashSet;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

pub use tools::types::BehaviorId;

use crate::stream::tracker::TurnActivity;
use crate::app::agent_view::AgentView;
use crate::app::root::{ActiveView, AppView, SessionPickerEntry, TrustState};
use crate::app::session::McpInitProgress;
use crate::app::session::{AgentId, AgentState};
use crate::appearance::AppearanceConfig;
use crate::appearance::LayoutConfig;
use crate::render::draw::CursorState;
use crate::scrollback::entry::{EntryId, ScrollbackEntry};
use crate::scrollback::state::ScrollbackState;
use crate::theme::Theme;
use crate::views::extensions_modal::{ExtensionsModalState, StatusFilter};
use crate::views::file_search::line_viewer::LineViewerState;
use crate::views::mcps_modal::{McpServerDisplayStatus, McpServerInfo};
use crate::views::modal::ActiveModal;
use crate::views::modal::CancelTurnViewState;
use crate::views::picker::{PickerEntry, PickerField, PickerState};
use crate::views::plan_approval_view::PlanApprovalViewState;
use crate::views::prompt_widget::PromptWidget;
use crate::views::question_view::QuestionViewState;
use crate::views::rewind::RewindState;
use crate::views::session_picker::SessionEntryData;
use crate::views::suggestion_controller::SuggestionController;

/// The shared renderer's minimum `/btw` panel dimensions.
pub const MINIMAL_BTW_MIN_WIDTH: u16 = 12;
pub const MINIMAL_BTW_MIN_HEIGHT: u16 = 3;

// ── AppView / AgentView ownership seam ─────────────────────────────────────
//
// `pager-minimal` is deliberately allowed to receive the view objects, but it
// must not know how those objects store state. Keep the cross-crate surface in
// this module: the minimal renderer can ask for a domain component or perform
// a named operation, while AppView/AgentView remain free to reorganize their
// fields in the core pager crate.

pub fn app_active_view(app: &AppView) -> &ActiveView {
    &app.active_view
}

/// The Agent that owns Minimal's input and the whole visible frame. Root
/// permissions interrupt child delegation, just as the shared input router does.
pub fn app_visible_agent(app: &AppView, id: AgentId) -> Option<&AgentView> {
    let root = app.agents.get(&id)?;
    Some(
        selected_child_key(root)
            .and_then(|key| root.subagent_views.get(key))
            .map_or(root, |child| child.as_ref()),
    )
}

pub fn app_visible_agent_mut(app: &mut AppView, id: AgentId) -> Option<&mut AgentView> {
    app.agents.get_mut(&id).map(visible_agent_mut)
}

pub(crate) fn visible_agent_mut(root: &mut AgentView) -> &mut AgentView {
    if let Some(key) = selected_child_key(root).cloned() {
        return root.subagent_views.get_mut(&key).expect("key checked");
    }
    root
}

fn selected_child_key(root: &AgentView) -> Option<&String> {
    if !root.permission_queue.is_empty() {
        return None;
    }
    root.active_subagent
        .as_ref()
        .filter(|key| root.subagent_views.contains_key(*key))
}

pub fn app_appearance(app: &AppView) -> &AppearanceConfig {
    &app.appearance
}

pub fn app_trust_state(app: &AppView) -> &TrustState {
    &app.trust_state
}

pub fn app_pending_action(app: &AppView) -> &Option<crate::app::root::PendingAction> {
    &app.pending_action
}

pub fn minimal_fps_rows(app: &AppView, available: u16) -> u16 {
    if app.fps_hud.enabled() {
        crate::views::fps_hud::FpsOverlay::minimal_rows(available)
    } else {
        0
    }
}

pub fn minimal_fps_overlay(app: &mut AppView) -> Option<crate::views::fps_hud::FpsOverlay> {
    app.fps_hud.overlay(0)
}

pub fn app_exit_suspension(app: &AppView) -> Option<crate::app::root::ExitSuspension> {
    app.exit_suspension.clone()
}

pub fn app_exit_suspension_rows(app: &AppView, width: u16) -> u16 {
    app.exit_suspension.as_ref().map_or(0, |suspension| {
        crate::app::root::exit_suspension_notice_rows(suspension, width)
    })
}

pub fn paint_exit_suspension_notice(
    buffer: &mut Buffer,
    area: Rect,
    suspension: &crate::app::root::ExitSuspension,
) {
    crate::app::root::paint_exit_suspension_notice(buffer, area, suspension);
}

pub fn app_cwd(app: &AppView) -> &std::path::Path {
    app.cwd.as_path()
}

pub fn app_set_pending_pager(
    app: &mut AppView,
    owner: AgentId,
    content: &str,
    ansi: bool,
) -> std::io::Result<()> {
    let agent = app.agents.get(&owner).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "transcript owner removed")
    })?;
    let pending = pending_pager_for_agent(owner, agent, content, ansi)?;
    app.pending_pager = Some(pending);
    Ok(())
}

pub fn app_set_pending_pager_for_transcript(
    app: &mut AppView,
    owner: &TranscriptBuild,
    content: &str,
    ansi: bool,
) -> std::io::Result<()> {
    let agent = transcript_owner_agent(app, owner).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "transcript owner removed or rebound",
        )
    })?;
    let pending = pending_pager_for_agent(owner.agent, agent, content, ansi)?;
    app.pending_pager = Some(pending);
    Ok(())
}

fn pending_pager_for_agent(
    owner: AgentId,
    agent: &AgentView,
    content: &str,
    ansi: bool,
) -> std::io::Result<crate::app::external_pager::PendingPager> {
    let path = crate::export_cmd::write_pager_transcript(content, ansi)?;
    Ok(crate::app::external_pager::PendingPager::new(
        path, ansi, owner, agent,
    ))
}

pub fn with_minimal_live_state<R>(
    app: &mut AppView,
    f: impl FnOnce(&mut CursorState, Option<&mut AgentView>, &AppearanceConfig) -> R,
) -> R {
    let active_id = match &app.active_view {
        ActiveView::Agent(id) => Some(*id),
        _ => None,
    };
    let active_agent = active_id
        .and_then(|id| app.agents.get_mut(&id))
        .map(visible_agent_mut);
    f(&mut app.cursor, active_agent, &app.appearance)
}

pub fn agent_state(agent: &AgentView) -> &AgentState {
    &agent.session.state
}

pub fn agent_pending_prompt_count(agent: &AgentView) -> usize {
    agent.session.pending_prompts.len()
}

pub fn agent_cwd(agent: &AgentView) -> &std::path::Path {
    agent.session.cwd.as_path()
}

/// Refresh the authoritative generated-media path set used to resolve short
/// transcript-relative links such as `images/1.png`.
pub fn ensure_agent_media_link_paths(agent: &mut AgentView) {
    agent.ensure_media_link_paths();
}

/// Absolute generated-media paths for hyperlink resolution.
pub fn agent_media_link_paths(agent: &AgentView) -> &[std::path::PathBuf] {
    &agent.media_link_paths
}

pub fn agent_current_model_name(agent: &AgentView) -> Option<String> {
    agent.session.models_for_display().current_model_name()
}

pub fn agent_prompt_model_label(agent: &AgentView) -> Option<String> {
    agent
        .session
        .prompt_model_label(crate::appearance::cache::load_show_model_provider())
}

pub fn agent_reasoning_effort(agent: &AgentView) -> Option<grow_runtime::ReasoningEffort> {
    agent.session.models_for_display().reasoning_effort
}

pub fn agent_model_context_window(agent: &AgentView) -> Option<u64> {
    agent.session.models_for_display().get_context_window()
}

pub fn agent_is_always_approve(agent: &AgentView) -> bool {
    agent.session.is_always_approve()
}

pub fn agent_is_auto(agent: &AgentView) -> bool {
    agent.session.is_auto()
}

/// Summary of the session's persisted `GoalState`: `(status_slug, objective, is_warning)`.
pub fn agent_goal_summary(agent: &AgentView) -> Option<(&'static str, &str, bool)> {
    let goal = agent.session.goal_state.as_ref()?;
    let status = match goal.status {
        crate::app::session::GoalDisplayStatus::Active => "active",
        crate::app::session::GoalDisplayStatus::Paused => "paused",
        crate::app::session::GoalDisplayStatus::Blocked => "blocked",
        crate::app::session::GoalDisplayStatus::BudgetLimited => "budget limited",
        crate::app::session::GoalDisplayStatus::Complete => "complete",
    };
    let warn = goal.status.uses_warning_chip()
        || goal.status == crate::app::session::GoalDisplayStatus::BudgetLimited;
    Some((status, goal.objective.as_str(), warn))
}

pub fn agent_scrollback(agent: &AgentView) -> &ScrollbackState {
    &agent.scrollback
}

pub fn agent_scrollback_mut(agent: &mut AgentView) -> &mut ScrollbackState {
    &mut agent.scrollback
}

/// Whether a reconnect `session/load` is currently staging an authoritative
/// replacement for this agent's retained projection. Minimal freezes native
/// scrollback commits and hides the staging tail until this resolves.
pub fn agent_session_reload_active(agent: &AgentView) -> bool {
    agent.session_reload.is_some()
}

/// Retain reversible live rendering until an inherited prefix can print first.
pub fn agent_native_history_pending(agent: &AgentView) -> bool {
    agent.session_reload.is_some() || agent.child_seed_history.is_some()
}

pub fn agent_prompt(agent: &AgentView) -> &PromptWidget {
    &agent.prompt
}

pub fn agent_behavior_switch_hint(agent: &AgentView) -> Option<&str> {
    agent.behavior_switch_target?;
    agent
        .mode_switch_banner
        .as_ref()
        .map(|(message, _)| message.as_str())
}

pub fn agent_prompt_mut(agent: &mut AgentView) -> &mut PromptWidget {
    &mut agent.prompt
}

pub fn agent_todo(agent: &AgentView) -> &crate::views::todo_pane::TodoPane {
    &agent.todo
}

pub fn agent_todo_mut(agent: &mut AgentView) -> &mut crate::views::todo_pane::TodoPane {
    &mut agent.todo
}

pub fn agent_active_modal(agent: &AgentView) -> Option<&ActiveModal> {
    agent.active_modal.as_ref()
}

pub fn agent_active_modal_mut(agent: &mut AgentView) -> &mut Option<ActiveModal> {
    &mut agent.active_modal
}

pub fn agent_permission_queue(
    agent: &AgentView,
) -> &std::collections::VecDeque<crate::views::permission_view::PermissionViewState> {
    &agent.permission_queue
}

pub fn agent_prompt_input_mode(agent: &AgentView) -> crate::app::agent_view::PromptInputMode {
    agent.prompt_input_mode
}

pub fn agent_multiline_mode(agent: &AgentView) -> bool {
    agent.multiline_mode
}

pub fn set_agent_active_pane(agent: &mut AgentView, pane: crate::app::agent_view::AgentPane) {
    agent.active_pane = pane;
}

pub fn agent_shared_queue_len(agent: &AgentView) -> usize {
    agent.session.server_queue.len()
}

pub fn agent_btw_state(agent: &AgentView) -> Option<&crate::views::btw_overlay::BtwOverlayState> {
    agent.btw_state.as_ref()
}

pub fn agent_btw_selection_model_mut(
    agent: &mut AgentView,
) -> &mut crate::scrollback::text_selection::ResolvedSelectionModel {
    &mut agent.last_btw_selection_model
}

pub fn set_agent_btw_area(agent: &mut AgentView, area: Rect) {
    agent.last_btw_area = area;
}

pub fn clear_agent_btw_geometry(agent: &mut AgentView) {
    agent.last_btw_selection_model = Default::default();
    agent.last_btw_area = Rect::default();
}

pub fn agent_context_used(agent: &AgentView) -> Option<u64> {
    agent.session.context_state.as_ref().map(|state| state.used)
}

pub fn agent_context_total(agent: &AgentView) -> Option<u64> {
    agent
        .session
        .context_state
        .as_ref()
        .and_then(|state| (state.total > 0).then_some(state.total))
}

pub fn agent_activity_started_at(agent: &AgentView) -> Option<std::time::Instant> {
    agent.session.activity_started_at
}

pub fn agent_turn_elapsed_at(
    agent: &AgentView,
    now: std::time::Instant,
) -> Option<std::time::Duration> {
    agent.turn_elapsed_at(now)
}

pub fn agent_is_bash_turn(agent: &AgentView) -> bool {
    agent.bash_turn
}

/// Whether minimal can paint and expose input geometry for this panel size.
pub fn minimal_btw_size_is_paintable(width: u16, height: u16) -> bool {
    width >= MINIMAL_BTW_MIN_WIDTH && height >= MINIMAL_BTW_MIN_HEIGHT
}

/// Whether cached minimal input geometry represents a painted panel.
pub fn minimal_btw_geometry_is_paintable(area: Rect) -> bool {
    minimal_btw_size_is_paintable(area.width, area.height)
}

/// Clamp desired `/btw` rows to the available minimal live-region rows.
pub fn minimal_btw_visible_height(desired: u16, width: u16, available: u16) -> u16 {
    if desired == 0 || !minimal_btw_size_is_paintable(width, available) {
        0
    } else {
        desired.min(available)
    }
}

/// Typed result of the minimal-only `/btw` pre-router.
#[derive(Debug)]
pub enum MinimalBtwInput {
    /// Minimal consumed the event; the shared/fullscreen router must not run.
    Handled(Box<crate::app::root::InputOutcome>),
    /// Another minimal surface owns the event; delegate to its shared handler.
    Occluded,
    /// The plain live surface is active but `/btw` declined the event.
    Delegate,
}

/// Per-agent ownership of a minimal `/btw` panel and its in-flight response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MinimalBtwLifecycle {
    Active {
        request_id: Option<uuid::Uuid>,
        revision: uuid::Uuid,
    },
    Suspended {
        revision: uuid::Uuid,
    },
}

/// Complete minimal lifecycle moved aside while a painted modal handles input.
pub(crate) struct SuspendedMinimalBtwLifecycle {
    state: crate::views::btw_overlay::BtwOverlayState,
    request_id: Option<uuid::Uuid>,
    revision: uuid::Uuid,
    focused: bool,
}

// ── Consolidated minimal-mode state (AppView::minimal_state) ─────────────────
//
// Minimal's private per-session state, consolidated into a single field on the
// central `AppView` instead of several loose `pub` fields. Default-empty and
// inert outside `--minimal`.

/// In-progress incremental `/transcript` build (minimal mode).
///
/// The full-fidelity ANSI transcript is a layout + syntax-highlight pass over
/// the whole session; building it in one shot froze the event loop, and the
/// block model is `!Send` (syntect's resumable highlighter state lives inside
/// markdown blocks) so it cannot move to a worker. Instead the minimal draw
/// loop renders a **time-budgeted slice per frame**
/// (`pager-minimal::full_view::pump_transcript`) — the same
/// amortization the reference scrollback TUIs use for transcript-scale work —
/// and arms `pending_pager` when done.
pub struct TranscriptBuild {
    /// The agent whose conversation this build snapshots. The pump resolves
    /// entries against THIS agent — never the active view: `EntryId`s are
    /// per-`ScrollbackState` counters (every state starts at 1), so resolving
    /// the snapshot against whichever agent happens to be active after a
    /// session switch would silently stitch the transcript from another
    /// session's blocks. Keying by owner also keeps the build alive (and the
    /// pager opening) when the user tabs away mid-build.
    pub agent: crate::app::session::AgentId,
    /// Root view identity used to reject a replaced/rebound root owner.
    pub root_view_agent_id: crate::app::session::AgentId,
    /// Root session identity at request time, including when the selected view is a child.
    pub root_session_id: Option<crate::event_model::SessionId>,
    /// Exact view identity under the root; differs from `agent` for a child.
    pub view_agent_id: crate::app::session::AgentId,
    /// Captured child key, if the command was accepted by a child view.
    pub child_session_id: Option<String>,
    /// The selected view's session binding at request time.
    pub session_id: Option<crate::event_model::SessionId>,
    /// Reload invalidated the snapshot; refresh from final state before pumping.
    pub restart_after_reload: bool,
    /// Snapshot of the entry IDs to render, in conversation order. IDs are
    /// re-resolved per slice, so entries removed mid-build (rewind / clear)
    /// are skipped instead of skewing positions.
    pub ids: Vec<EntryId>,
    /// Next index into `ids` to render.
    pub next: usize,
    /// Accumulated ANSI output.
    pub out: String,
    /// Monotonic request generation used to discard superseded write results.
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptOwner {
    pub(crate) root_agent: crate::app::session::AgentId,
    pub(crate) root_view_agent_id: crate::app::session::AgentId,
    pub(crate) root_session_id: Option<crate::event_model::SessionId>,
    pub(crate) view_agent_id: crate::app::session::AgentId,
    pub(crate) child_session_id: Option<String>,
    pub(crate) session_id: Option<crate::event_model::SessionId>,
}

impl TranscriptBuild {
    pub(crate) fn owner(&self) -> TranscriptOwner {
        TranscriptOwner {
            root_agent: self.agent,
            root_view_agent_id: self.root_view_agent_id,
            root_session_id: self.root_session_id.clone(),
            view_agent_id: self.view_agent_id,
            child_session_id: self.child_session_id.clone(),
            session_id: self.session_id.clone(),
        }
    }
}

/// Minimal-mode-only state held on [`AppView::minimal_state`].
#[derive(Default)]
pub(crate) struct MinimalState {
    /// Pin the todo panel visible (minimal reuses Ctrl+T for this).
    pub(crate) show_todos: bool,
    /// A welcome card is queued to commit into native scrollback next draw.
    pub(crate) welcome_pending: bool,
    /// Entry IDs queued by Ctrl+E / `/expand` to re-print fully expanded (K10).
    pub(crate) pending_expand: Vec<EntryId>,
    /// In-progress `/transcript` build, pumped one slice per frame.
    pub(crate) transcript: Option<TranscriptBuild>,
    /// Current request generation; completions from earlier writes are dropped.
    pub(crate) transcript_generation: u64,
    /// Last plan appended to each view. Switching away and back reprints that
    /// view's history, not a second copy of its current plan block.
    pub(crate) committed_plans: Vec<(TranscriptOwner, String)>,
    /// Exact owner printed in this terminal's visible Minimal screen epoch.
    pub(crate) visible_owner: Option<TranscriptOwner>,
    /// Temporary alternate-screen browser over this view's scrollback.
    ///
    /// Bound to the visible [`TranscriptOwner`]. It is a render host only:
    /// the history window stays on the agent scrollback, and native commit
    /// state is not part of this value.
    pub(crate) history_browser: Option<crate::minimal_history::HistoryBrowser>,
}

pub fn minimal_visible_owner(app: &AppView) -> Option<TranscriptOwner> {
    let ActiveView::Agent(root_id) = app.active_view else {
        return None;
    };
    let root = app.agents.get(&root_id)?;
    let child_key = selected_child_key(root).cloned();
    let visible = child_key
        .as_ref()
        .and_then(|key| root.subagent_views.get(key))
        .map_or(root, |child| child.as_ref());
    Some(TranscriptOwner {
        root_agent: root_id,
        root_view_agent_id: root.session.id,
        root_session_id: root.session.session_id.clone(),
        view_agent_id: visible.session.id,
        child_session_id: child_key,
        session_id: visible.session.session_id.clone(),
    })
}

pub fn minimal_printed_owner(app: &AppView) -> Option<&TranscriptOwner> {
    app.minimal_state.visible_owner.as_ref()
}

/// Called only after the terminal screen was successfully cleared for `owner`.
pub fn begin_minimal_visible_epoch(app: &mut AppView, owner: Option<TranscriptOwner>) {
    if let Some(id) = owner.as_ref().map(|owner| owner.root_agent)
        && let Some(agent) = app_visible_agent_mut(app, id)
    {
        agent.scrollback.reset_minimal_native_frontier();
    }
    app.minimal_state.pending_expand.clear();
    app.minimal_state.visible_owner = owner;
}

/// The visible agent still has an unloaded history cut, so Minimal can offer PageUp.
pub fn agent_has_history_cut(agent: &AgentView) -> bool {
    agent.history_cut.is_some()
}

/// True while a history screen is entering, showing, or waiting to leave.
/// Native commit and the live frame stay paused until the leave write succeeds.
pub fn minimal_history_browsing(app: &AppView) -> bool {
    app.minimal_state.history_browser.is_some()
}

/// Live-row hint. Hidden once the alternate screen owns the frame.
pub fn minimal_history_pageup_hint(app: &AppView) -> bool {
    if minimal_history_browsing(app) {
        return false;
    }
    let ActiveView::Agent(id) = app.active_view else {
        return false;
    };
    app_visible_agent(app, id).is_some_and(agent_has_history_cut)
}

/// Drive the temporary history screen. `Ok(true)` means this frame painted the
/// browser and native commit must not run. `Ok(false)` means Minimal should
/// continue the live frame. `Err` means an alternate-screen switch failed; the
/// browser state is unchanged and the caller must close the synchronized update.
pub fn present_minimal_history(
    app: &mut AppView,
    terminal: &mut crate::app::PagerTerminal,
    frame: crate::motion::FrameStamp,
) -> std::io::Result<bool> {
    crate::minimal_history::present(app, terminal, frame)
}

/// Test-only: install an older prefix through the real history replace path.
/// Existing tail ids and their commit bits stay in place.
#[cfg(any(test, feature = "test-support"))]
pub fn prepend_committed_history_for_test(sb: &mut ScrollbackState, text: &str) {
    let mut history = ScrollbackState::new();
    history.push_block(crate::scrollback::block::RenderBlock::notice(text));
    sb.replace_history_prefix(history, 0, true);
}

/// Test-only screen mode so sibling crates can drive Minimal's input hook.
#[cfg(any(test, feature = "test-support"))]
pub fn set_screen_mode_minimal_for_test(app: &mut AppView) {
    app.screen_mode = crate::app::ScreenMode::Minimal;
}

/// Test-only history cut, used by the live-row PageUp hint.
#[cfg(any(test, feature = "test-support"))]
pub fn set_history_cut_for_test(agent: &mut AgentView, cut: Option<String>) {
    agent.history_cut = cut;
}

/// `AppView::minimal_state.show_todos`.
pub fn minimal_show_todos(app: &AppView) -> bool {
    app.minimal_state.show_todos
}

/// `AppView::minimal_state.welcome_pending`.
pub fn minimal_welcome_pending(app: &AppView) -> bool {
    app.minimal_state.welcome_pending
}

/// A new-session card may be printed only after the root Agent has acquired
/// its session identity. Binding changes Minimal's visible owner and clears
/// the placeholder epoch's screen.
pub fn minimal_welcome_session_ready(app: &AppView) -> bool {
    let ActiveView::Agent(id) = app.active_view else {
        return false;
    };
    app.agents
        .get(&id)
        .is_some_and(|agent| agent.session.session_id.is_some())
}

/// `AppView::minimal_state.welcome_pending` (write).
pub fn set_minimal_welcome_pending(app: &mut AppView, on: bool) {
    app.minimal_state.welcome_pending = on;
}

/// `AppView::minimal_state.pending_expand` (read).
pub fn minimal_pending_expand(app: &AppView) -> &[EntryId] {
    &app.minimal_state.pending_expand
}

/// Drain `AppView::minimal_state.pending_expand` (Ctrl+E / `/expand` queue).
pub fn take_minimal_pending_expand(app: &mut AppView) -> Vec<EntryId> {
    std::mem::take(&mut app.minimal_state.pending_expand)
}

/// Put drained expand IDs back at the FRONT of the queue (a terminal write
/// failed mid-drain): they retry next frame, ahead of any newly queued Ctrl+E.
pub fn requeue_minimal_pending_expand(app: &mut AppView, mut ids: Vec<EntryId>) {
    ids.extend(std::mem::take(&mut app.minimal_state.pending_expand));
    app.minimal_state.pending_expand = ids;
}

// ── Incremental /transcript build ────────────────────────────────────────────

/// Arm the incremental minimal `/transcript` build from the active agent's
/// conversation. No-op when a build is already running (the in-flight one
/// wins) — and pushes the "nothing to show" system block when the conversation
/// is empty. The minimal draw loop pumps the build a slice per frame and arms
/// `pending_pager` on completion.
pub fn request_minimal_transcript(app: &mut AppView) {
    if app.minimal_state.transcript.is_some() {
        return;
    }
    let ActiveView::Agent(id) = &app.active_view else {
        return;
    };
    let id = *id;
    let Some(root) = app.agents.get_mut(&id) else {
        return;
    };
    let root_session_id = root.session.session_id.clone();
    let root_view_agent_id = root.session.id;
    let root_binding_epoch = root.session_binding_epoch;
    let child_session_id = selected_child_key(root).cloned();
    let agent = if let Some(sid) = child_session_id.as_ref() {
        let Some(child) = root.subagent_views.get_mut(sid) else {
            return;
        };
        &mut **child
    } else {
        root
    };
    if agent.session.loading_replay && agent.session_reload.is_none() {
        agent
            .scrollback
            .push_block(crate::scrollback::block::RenderBlock::notice(
                "Session history is still loading. Try /transcript again when loading finishes.",
            ));
        return;
    }
    if agent.history_is_partial {
        let Some(session_id) = agent.session.session_id.clone() else {
            agent
                .scrollback
                .push_block(crate::scrollback::block::RenderBlock::notice(
                    "The complete transcript is not available until this session is saved.",
                ));
            return;
        };
        app.pending_effects
            .push(crate::app::actions::Effect::ReadCompleteTranscript {
                agent_id: agent.session.id,
                root_agent_id: id,
                root_binding_epoch,
                session_id,
                binding_epoch: agent.session_binding_epoch,
                purpose: crate::app::actions::CompleteTranscriptPurpose::Pager,
            });
        return;
    }
    let sb = &agent.scrollback;
    let ids: Vec<EntryId> = (0..sb.len())
        .filter_map(|i| sb.entry(i).map(|e| e.id))
        .collect();
    if ids.is_empty() && agent.session_reload.is_none() {
        agent
            .scrollback
            .push_block(crate::scrollback::block::RenderBlock::notice(
                "No conversation transcript to view yet",
            ));
        return;
    }
    let view_agent_id = agent.session.id;
    let session_id = agent.session.session_id.clone();
    let restart_after_reload = agent.session_reload.is_some();
    app.minimal_state.transcript_generation =
        app.minimal_state.transcript_generation.wrapping_add(1);
    app.minimal_state.transcript = Some(TranscriptBuild {
        agent: id,
        root_view_agent_id,
        root_session_id,
        view_agent_id,
        child_session_id,
        session_id,
        restart_after_reload,
        ids,
        next: 0,
        out: String::new(),
        generation: app.minimal_state.transcript_generation,
    });
}

/// Take the in-progress transcript build out of the state for one pump slice
/// (the pump needs `&AgentView` and the build simultaneously; taking avoids a
/// double `&mut AppView` borrow). Put it back via [`set_minimal_transcript`]
/// unless the slice finished it.
pub fn take_minimal_transcript(app: &mut AppView) -> Option<TranscriptBuild> {
    let mut build = app.minimal_state.transcript.take()?;
    let root_reloading = app
        .agents
        .get(&build.agent)
        .is_some_and(|root| root.session_reload.is_some());
    if transcript_owner_agent(app, &build).is_some_and(|agent| agent.history_is_partial) {
        if let Some(agent) = transcript_owner_agent_mut(app, &build) {
            agent
                .scrollback
                .push_block(crate::scrollback::block::RenderBlock::notice(
                    "The complete transcript is not available from the current history window.",
                ));
        }
        return None;
    }
    let agent = transcript_owner_agent(app, &build)?;
    if root_reloading || agent.session_reload.is_some() {
        // Also cover requests created after the reconnect entry hook.
        build.restart_after_reload = true;
        build.ids.clear();
        build.next = 0;
        build.out.clear();
        app.minimal_state.transcript = Some(build);
        return None;
    }
    if build.restart_after_reload {
        build.ids = (0..agent.scrollback.len())
            .filter_map(|i| agent.scrollback.entry(i).map(|entry| entry.id))
            .collect();
        build.next = 0;
        build.out.clear();
        build.restart_after_reload = false;
    }
    Some(build)
}

/// Resolve only the view captured by this build, never the current focus or a
/// different session that reused the child map key.
pub fn transcript_owner_agent<'a>(
    app: &'a AppView,
    build: &TranscriptBuild,
) -> Option<&'a AgentView> {
    let root = app.agents.get(&build.agent)?;
    if root.session.id != build.root_view_agent_id
        || root.session.session_id != build.root_session_id
    {
        return None;
    }
    let agent = match &build.child_session_id {
        Some(sid) => root.subagent_views.get(sid).map(|child| &**child)?,
        None => root,
    };
    (agent.session.id == build.view_agent_id && agent.session.session_id == build.session_id)
        .then_some(agent)
}

pub fn transcript_owner_agent_mut<'a>(
    app: &'a mut AppView,
    build: &TranscriptBuild,
) -> Option<&'a mut AgentView> {
    let root = app.agents.get_mut(&build.agent)?;
    if root.session.id != build.root_view_agent_id
        || root.session.session_id != build.root_session_id
    {
        return None;
    }
    let agent = match &build.child_session_id {
        Some(sid) => root.subagent_views.get_mut(sid).map(|child| &mut **child)?,
        None => root,
    };
    (agent.session.id == build.view_agent_id && agent.session.session_id == build.session_id)
        .then_some(agent)
}

/// Invalidate before replay can begin and finish between two render frames.
#[cfg(test)]
pub(crate) fn restart_minimal_transcript_after_reload(app: &mut AppView, agents: &[AgentId]) {
    if let Some(build) = app.minimal_state.transcript.as_mut()
        && agents.contains(&build.agent)
    {
        build.restart_after_reload = true;
        build.ids.clear();
        build.next = 0;
        build.out.clear();
    }
}

/// Store the (still unfinished) transcript build back after a pump slice.
pub fn set_minimal_transcript(app: &mut AppView, build: Option<TranscriptBuild>) {
    app.minimal_state.transcript = build;
}

/// Queue the final Minimal transcript snapshot write as an async Effect.
pub fn queue_minimal_transcript_snapshot(app: &mut AppView, build: TranscriptBuild) {
    if transcript_owner_agent(app, &build).is_some_and(|agent| agent.history_is_partial) {
        if let Some(agent) = transcript_owner_agent_mut(app, &build) {
            agent
                .scrollback
                .push_block(crate::scrollback::block::RenderBlock::notice(
                    "The complete transcript is not available from the current history window.",
                ));
        }
        return;
    }
    app.pending_effects.push(
        crate::app::actions::Effect::WriteMinimalTranscriptSnapshot {
            generation: build.generation,
            owner: build.owner(),
            content: build.out,
        },
    );
}

/// Apply a finished worker result only while its request and owner are still current.
pub(crate) fn complete_minimal_transcript_snapshot(
    app: &mut AppView,
    generation: u64,
    owner: TranscriptOwner,
    result: Result<tempfile::TempPath, String>,
) {
    if app.minimal_state.transcript_generation != generation {
        return;
    }
    let Some(root) = app.agents.get(&owner.root_agent) else {
        return;
    };
    if root.session.id != owner.root_view_agent_id
        || root.session.session_id != owner.root_session_id
    {
        return;
    }
    let agent = match &owner.child_session_id {
        Some(sid) => root.subagent_views.get(sid).map(|child| &**child),
        None => Some(root),
    };
    let Some(agent) = agent.filter(|agent| {
        agent.session.id == owner.view_agent_id && agent.session.session_id == owner.session_id
    }) else {
        return;
    };

    let result = if agent.history_is_partial {
        Err("The complete transcript is not available from the current history window.".into())
    } else {
        result.map_err(|error| format!("Failed to write transcript: {error}"))
    };
    match result {
        Ok(path) => {
            let pending =
                crate::app::external_pager::PendingPager::new(path, true, owner.root_agent, agent);
            app.pending_pager = Some(pending);
        }
        Err(message) => {
            let root = app
                .agents
                .get_mut(&owner.root_agent)
                .expect("owner validated");
            let target = match &owner.child_session_id {
                Some(sid) => root.subagent_views.get_mut(sid).map(|child| &mut **child),
                None => Some(root),
            };
            if let Some(agent) = target.filter(|agent| {
                agent.session.id == owner.view_agent_id
                    && agent.session.session_id == owner.session_id
            }) {
                agent
                    .scrollback
                    .push_block(crate::scrollback::block::RenderBlock::notice(message));
            }
        }
    }
}

/// Progress of the in-flight transcript build (`rendered`, `total`), for the
/// status row. `None` when no build is running.
pub fn minimal_transcript_progress(app: &AppView) -> Option<(usize, usize)> {
    app.minimal_state
        .transcript
        .as_ref()
        .map(|b| (b.next, b.ids.len()))
}

/// Last plan appended to the currently selected Minimal view.
pub fn minimal_committed_plan_id(app: &AppView) -> Option<&str> {
    let owner = minimal_visible_owner(app)?;
    app.minimal_state
        .committed_plans
        .iter()
        .find(|(previous, _)| *previous == owner)
        .map(|(_, id)| id.as_str())
}

/// Whether minimal's Ctrl+O remap opens the full-transcript pager *right now*.
///
/// Minimal remaps Ctrl+O to `Action::OpenTranscriptPager` — **except** when
/// Ctrl+O is bound to interject (Apple Terminal: the kitty keyboard protocol is
/// unavailable, so Ctrl+Enter doesn't arrive and Ctrl+I aliases to Tab —
/// Ctrl+O is the only interject chord left) AND an interject would actually
/// consume the press:
///
/// - editing a queued row (the interject key saves / interjects the edit), or
/// - a turn is running with a non-empty composer, or
/// - a turn is running with an empty composer **and** a visible queued
///   follow-up (prompt-path force-send of the top queue row — same as full TUI)
///
/// Outside those states the interject path is a documented silent no-op
/// (idle / empty composer with no queue → `InputOutcome::Changed`), which made
/// Ctrl+O appear dead on Apple Terminal — so the remap takes the key and opens
/// the transcript instead. `AppView::minimal_key_intercept` gates on this same
/// predicate, and minimal's info-row hint re-evaluates it every frame, so the
/// advertised key ("ctrl+o transcript" vs the `/transcript` fallback) always
/// matches what the press would do.
pub fn minimal_ctrl_o_opens_transcript(app: &AppView) -> bool {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let ctrl_o = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
    if !app
        .registry
        .matches_id(crate::actions::ActionId::InterjectPrompt, &ctrl_o)
    {
        // Ctrl+O is not the interject chord (everything but Apple Terminal):
        // the remap always owns the key.
        return true;
    }
    let ActiveView::Agent(id) = &app.active_view else {
        return true;
    };
    let Some(agent) = app_visible_agent(app, *id) else {
        return true;
    };
    // Editing a queued row: the interject key saves (idle) or interjects
    // (running) the edited text — never steal it mid-edit.
    if matches!(
        agent.prompt_mode,
        crate::app::agent_view::PromptMode::EditingQueued { .. }
    ) {
        return false;
    }
    // Matches prompt-path steering: non-empty composer text or a visible,
    // prompt-like queued follow-up. Bash/control rows do not consume the key.
    let has_queued_follow_up = agent.held_queue_top_sendable();
    let has_payload = !agent.prompt.text().trim().is_empty() || has_queued_follow_up;
    !crate::actions::ActionRegistry::interjection_possible(
        agent.session.state.is_turn_running(),
        has_payload,
    )
}

/// Record the plan appended to the currently selected Minimal view.
pub fn set_minimal_committed_plan_id(app: &mut AppView, id: Option<String>) {
    let Some(owner) = minimal_visible_owner(app) else {
        return;
    };
    app.minimal_state.committed_plans.retain(|(previous, _)| {
        previous.root_agent != owner.root_agent
            || previous.child_session_id != owner.child_session_id
    });
    if let Some(id) = id {
        app.minimal_state.committed_plans.push((owner, id));
    }
}

// ── AgentView field accessors ────────────────────────────────────────────────

/// `AgentSession::last_activity` (read).
pub fn last_activity(v: &AgentView) -> Option<&TurnActivity> {
    v.session.last_activity.as_ref()
}

/// `AgentSession::last_activity` (write).
pub fn set_last_activity(v: &mut AgentView, val: Option<TurnActivity>) {
    v.session.last_activity = val;
}

/// `AgentView::extensions_modal`.
pub fn extensions_modal(v: &AgentView) -> Option<&ExtensionsModalState> {
    v.extensions_modal.as_ref()
}

/// `AgentView::extensions_modal` (mutable — minimal reuses the full-TUI modal
/// renderer, which takes `&mut ExtensionsModalState`, and updates render-stored
/// picker row state).
pub fn extensions_modal_mut(v: &mut AgentView) -> Option<&mut ExtensionsModalState> {
    v.extensions_modal.as_mut()
}

/// `AgentView::question_view`.
pub fn question_view(v: &AgentView) -> Option<&QuestionViewState> {
    v.question_view.as_ref()
}

/// `AgentView::question_view` (mutable — minimal clamps the scroll offset).
pub fn question_view_mut(v: &mut AgentView) -> Option<&mut QuestionViewState> {
    v.question_view.as_mut()
}

/// `AgentView::hovered_question_item`.
pub fn hovered_question_item(v: &AgentView) -> Option<usize> {
    v.hovered_question_item
}

/// `AgentView::hovered_permission_item`.
pub fn hovered_permission_item(v: &AgentView) -> Option<usize> {
    v.hovered_permission_item
}

/// Confirmed or optimistically selected user-facing Behavior.
pub fn effective_behavior_mode(v: &AgentView) -> BehaviorId {
    v.session.effective_behavior()
}

/// Current Plan phase supplied by `CurrentModeUpdate` metadata.
pub fn plan_phase(v: &AgentView) -> Option<&str> {
    v.session.plan_phase.as_deref()
}

/// Session-owned MCP initialization progress for this view.
pub fn mcp_init_progress(v: &AgentView) -> Option<&McpInitProgress> {
    v.session.mcp_init_progress()
}

/// `AgentView::plan_approval_view`.
pub fn plan_approval_view(v: &AgentView) -> Option<&PlanApprovalViewState> {
    v.plan_approval_view.as_ref()
}

/// The currently open line viewer, including ordinary and retained Plan previews.
pub fn agent_line_viewer(v: &AgentView) -> Option<&LineViewerState> {
    v.line_viewer.as_ref()
}

/// Mutable line viewer access for Minimal's embedded preview renderer.
pub fn agent_line_viewer_mut(v: &mut AgentView) -> Option<&mut LineViewerState> {
    v.line_viewer.as_mut()
}

/// Number of comments attached to the currently open Plan preview.
pub fn agent_plan_comment_count(v: &AgentView) -> usize {
    v.plan_comments.len()
}

/// Whether an approval response still awaits authoritative confirmation.
pub fn agent_plan_decision_pending(v: &AgentView) -> bool {
    v.pending_plan_approval_decision.is_some()
}

#[cfg(any(test, feature = "test-support"))]
pub fn set_plan_approval_for_test(v: &mut AgentView, approval: PlanApprovalViewState) {
    v.plan_approval_view = Some(approval);
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_plan_approval(
    focus: crate::views::plan_approval_view::PlanApprovalFocus,
) -> PlanApprovalViewState {
    use crate::views::plan_approval_view::PlanApprovalExtRequest;
    use crate::views::prompt_widget::StashedPrompt;

    let (tx, _rx) = tokio::sync::oneshot::channel();
    let mut approval = PlanApprovalViewState::new(
        PlanApprovalExtRequest {
            session_id: "test-session".into(),
            tool_call_id: "plan-call".into(),
            plan_content: "# Plan\n\n- Keep this visible".into(),
            submission_id: 1,
            artifact_revision: 1,
            artifact_hash: "a".repeat(64),
        },
        StashedPrompt {
            text: String::new(),
            cursor: 0,
            images: Vec::new(),
            chip_elements: Vec::new(),
            image_counter: 0,
            image_undo_stash: Vec::new(),
        },
        tx,
    );
    approval.focus = focus;
    approval
}

#[cfg(any(test, feature = "test-support"))]
pub fn set_plan_viewer_for_test(
    v: &mut AgentView,
    viewer: crate::views::file_search::line_viewer::LineViewerState,
) {
    v.line_viewer = Some(viewer);
}

#[cfg(any(test, feature = "test-support"))]
pub fn approve_then_rebuild_plan_approval_for_test(v: &mut AgentView) {
    use crate::views::plan_approval_view::PlanApprovalExtRequest;

    let _ = v.approve_plan();
    let old = v.plan_approval_view.take().expect("approval fixture");
    let (tx, _rx) = tokio::sync::oneshot::channel();
    let request = PlanApprovalExtRequest {
        session_id: old.source_session_id.clone(),
        tool_call_id: old.tool_call_id.clone(),
        plan_content: old.plan_content.clone(),
        submission_id: old.submission_id,
        artifact_revision: old.artifact_revision,
        artifact_hash: old.artifact_hash.clone(),
    };
    let mut rebuilt = PlanApprovalViewState::new(request, old.stashed_prompt, tx);
    rebuilt.interaction_id = old.interaction_id;
    rebuilt.focus = old.focus;
    rebuilt.comments = old.comments;
    rebuilt.next_comment_id = old.next_comment_id;
    v.plan_approval_view = Some(rebuilt);
}

/// Whether the minimal `/btw` panel is the painted input owner.
///
/// This mirrors the shared router's surface cascade: everything that handles
/// input before `/btw`, plus the later prompt-replacing surfaces that minimal
/// paints in place of the panel, takes precedence here. Keeping the complete
/// owner predicate at the minimal facade gives paint and minimal input one
/// canonical answer without changing the fullscreen router.
pub fn minimal_btw_surface_available(v: &AgentView) -> bool {
    v.active_subagent.is_none()
        && v.image_viewer.is_none()
        && !(v.show_goal_detail && v.session.goal_state.is_some())
        && v.line_viewer.is_none()
        && v.extensions_modal.is_none()
        && v.agents_modal.is_none()
        && v.block_viewer.is_none()
        && v.active_modal.is_none()
        && v.no_input_overlay_pending()
        && v.rewind_state.is_none()
}

/// Start a correlated minimal `/btw` loading panel on this agent.
pub fn start_minimal_btw(v: &mut AgentView, question: String) -> uuid::Uuid {
    let request_id = uuid::Uuid::new_v4();
    v.minimal_btw_lifecycle = Some(MinimalBtwLifecycle::Active {
        request_id: Some(request_id),
        revision: uuid::Uuid::new_v4(),
    });
    v.btw_state = Some(crate::views::btw_overlay::BtwOverlayState::Loading { question });
    v.btw_focused = false;
    request_id
}

/// Apply a minimal `/btw` response only when it still owns the loading panel.
pub fn finish_minimal_btw(
    v: &mut AgentView,
    request_id: uuid::Uuid,
    result: Result<String, String>,
) -> bool {
    let Some(MinimalBtwLifecycle::Active {
        request_id: Some(active_id),
        ..
    }) = v.minimal_btw_lifecycle
    else {
        return false;
    };
    if active_id != request_id {
        return false;
    }
    let Some(crate::views::btw_overlay::BtwOverlayState::Loading { question }) = v.btw_state.take()
    else {
        return false;
    };
    v.minimal_btw_lifecycle = Some(MinimalBtwLifecycle::Active {
        request_id: None,
        revision: uuid::Uuid::new_v4(),
    });
    match result {
        Ok(response) => {
            v.btw_state = Some(crate::views::btw_overlay::BtwOverlayState::done(
                question, response,
            ));
            v.btw_focused = true;
        }
        Err(error) => {
            v.btw_state =
                Some(crate::views::btw_overlay::BtwOverlayState::Error { question, error });
            v.btw_focused = false;
        }
    }
    true
}

/// Invalidate and clear the complete minimal `/btw` lifecycle.
pub fn clear_minimal_btw(v: &mut AgentView) {
    if v.minimal_btw_lifecycle.is_none() {
        return;
    }
    v.minimal_btw_lifecycle = None;
    v.btw_state = None;
    v.btw_focused = false;
    v.last_btw_area = Rect::default();
    v.last_btw_selection_model = Default::default();
    v.hit_btw_close.clear();
    clear_btw_drag_state(v);
}

/// Clear text-drag state only when it belongs to the minimal `/btw` surface.
///
/// Kept in this facade rather than widening the viewer module's private helper:
/// minimal already owns this lifecycle reset and is the only cross-module caller.
fn clear_btw_drag_state(v: &mut AgentView) {
    let is_btw = v
        .pending_text_drag
        .is_some_and(|p| p.anchor.entry_idx == crate::views::btw_overlay::BTW_OVERLAY_ENTRY_IDX)
        || v.drag_selection.as_ref().is_some_and(|d| {
            d.anchor.entry_idx == crate::views::btw_overlay::BTW_OVERLAY_ENTRY_IDX
        });
    if is_btw {
        v.pending_text_drag = None;
        v.drag_selection = None;
        v.drag_autoscroll = None;
        v.last_drag_mouse = None;
    }
}

/// Atomically suspend the complete lifecycle while another surface handles input.
pub(crate) fn suspend_minimal_btw(v: &mut AgentView) -> Option<SuspendedMinimalBtwLifecycle> {
    let MinimalBtwLifecycle::Active {
        request_id,
        revision,
    } = v.minimal_btw_lifecycle?
    else {
        return None;
    };
    let state = v.btw_state.take()?;
    v.minimal_btw_lifecycle = Some(MinimalBtwLifecycle::Suspended { revision });
    let focused = std::mem::replace(&mut v.btw_focused, false);
    Some(SuspendedMinimalBtwLifecycle {
        state,
        request_id,
        revision,
        focused,
    })
}

/// Restore only if delegated handling left the same suspension marker intact.
pub(crate) fn restore_minimal_btw(v: &mut AgentView, suspended: SuspendedMinimalBtwLifecycle) {
    if v.minimal_btw_lifecycle
        != Some(MinimalBtwLifecycle::Suspended {
            revision: suspended.revision,
        })
    {
        return;
    }
    v.btw_state = Some(suspended.state);
    v.btw_focused = suspended.focused;
    v.minimal_btw_lifecycle = Some(MinimalBtwLifecycle::Active {
        request_id: suspended.request_id,
        revision: suspended.revision,
    });
}

/// `AgentView::btw_focused` — whether Up/Down/PgUp/PgDn scroll the `/btw`
/// panel (set when a Done answer arrives; cleared when the user returns to
/// the prompt). Minimal paints the focus ring / ↑↓ hint from this flag.
pub fn btw_focused(v: &AgentView) -> bool {
    v.btw_focused
}

/// `AgentView::cancel_turn_view`.
pub fn cancel_turn_view(v: &AgentView) -> Option<&CancelTurnViewState> {
    v.cancel_turn_view.as_ref()
}

/// `AgentView::cancel_turn_buttons` (mutable — the renderer fills the hit-test
/// rects).
pub fn cancel_turn_buttons_mut(v: &mut AgentView) -> &mut Vec<Rect> {
    &mut v.cancel_turn_buttons
}

/// `AgentView::rewind_state`.
pub fn rewind_state(v: &AgentView) -> Option<&RewindState> {
    v.rewind_state.as_ref()
}

// ── AgentView method wrappers ────────────────────────────────────────────────

/// [`AgentView::resolve_turn_activity`].
pub fn resolve_turn_activity(v: &AgentView) -> Option<TurnActivity> {
    v.resolve_turn_activity()
}

/// [`AgentView::renders_parked`].
pub fn renders_parked(v: &AgentView) -> bool {
    v.renders_parked()
}

/// [`AgentView::watchers`] — idle-surviving background work (running
/// commands / monitors / loops / subagents) for the shared turn-status
/// widget's "… still running" cue.
pub fn watchers(v: &AgentView) -> crate::views::turn_status::Watchers {
    v.watchers()
}

/// Shell/Pager control desired-state projection for minimal's live status row.
/// Transient controls never become committed scrollback entries.
pub fn control_status(v: &AgentView, width: usize) -> Option<String> {
    v.session.live_status(width)
}

/// [`AgentView::held_queue_count`].
pub fn held_queue_count(v: &AgentView) -> usize {
    v.held_queue_count()
}

/// [`AgentView::held_queue_top_sendable`].
pub fn held_queue_top_sendable(v: &AgentView) -> bool {
    v.held_queue_top_sendable()
}

/// [`AgentView::sync_pending_user_input_marks`].
pub fn sync_pending_user_input_marks(v: &mut AgentView) {
    v.sync_pending_user_input_marks();
}

/// Scrollback entry id of the tool row for `tool_call_id`, while the tracker
/// still has that tool pending. `None` once it has been reaped, or if it never
/// reached scrollback.
pub fn pending_tool_entry_id(v: &AgentView, tool_call_id: &str) -> Option<EntryId> {
    v.session.tracker.pending_tool_entry_id(tool_call_id)
}

/// [`AgentView::draw_active_modal`] — minimal reuses the full-TUI modal renderer.
pub fn draw_active_modal(
    v: &mut AgentView,
    area: Rect,
    buf: &mut Buffer,
    theme: Theme,
    compact: bool,
    frame: crate::motion::FrameStamp,
) {
    v.draw_active_modal(area, buf, theme, compact, frame);
}

/// [`AgentView::drain_blocked`].
pub fn drain_blocked(v: &AgentView) -> bool {
    v.drain_blocked()
}

// ── PromptWidget accessors ───────────────────────────────────────────────────

/// `PromptWidget::suggestions`.
pub fn prompt_suggestions(pw: &PromptWidget) -> &SuggestionController {
    &pw.suggestions
}

// ── Dropdown chrome ──────────────────────────────────────────────────────────

/// Lay out the inline dropdown chrome and return the item area rect
/// (`DropdownChrome::items`), or `None` when it doesn't fit. Wraps
/// [`crate::app::agent_view::render_dropdown_chrome`]; the `DropdownChrome` DTO
/// itself stays crate-internal.
#[allow(clippy::too_many_arguments)]
pub fn dropdown_chrome_items(
    buf: &mut Buffer,
    item_count: usize,
    item_rows: u16,
    inline_prompt_area: Option<Rect>,
    layout_prompt: Rect,
    area: Rect,
    layout_cfg: &LayoutConfig,
    compact: bool,
    below: bool,
    theme: &Theme,
) -> Option<Rect> {
    crate::app::agent_view::render_dropdown_chrome(
        buf,
        item_count,
        item_rows,
        inline_prompt_area,
        layout_prompt,
        area,
        layout_cfg,
        compact,
        below,
        theme,
    )
    .map(|chrome| chrome.items)
}

// ── MCP picker rows ──────────────────────────────────────────────────────────

/// Build the MCP-servers picker rows, returning `(labels, group_keys,
/// data_indices)`. Wraps [`crate::views::extensions_modal::build_mcp_servers_picker_rows`];
/// the `McpServersPickerRows` DTO stays crate-internal.
pub fn build_mcp_picker_rows(
    servers: &[McpServerInfo],
    query: &str,
    filter: StatusFilter,
    collapsed_sections: &HashSet<String>,
    tools_expanded: &HashSet<usize>,
) -> (Vec<String>, Vec<Option<String>>, Vec<Option<usize>>) {
    let rows = crate::views::extensions_modal::build_mcp_servers_picker_rows(
        servers,
        query,
        filter,
        collapsed_sections,
        tools_expanded,
    );
    (rows.labels, rows.group_keys, rows.data_indices)
}

/// [`crate::views::extensions_modal::mcp_section_children_hidden`].
pub fn mcp_section_children_hidden(
    collapsed_sections: &HashSet<String>,
    section_key: &str,
    searching: bool,
) -> bool {
    crate::views::extensions_modal::mcp_section_children_hidden(
        collapsed_sections,
        section_key,
        searching,
    )
}

/// [`McpServerDisplayStatus::theme_color`].
pub fn mcp_status_theme_color(status: &McpServerDisplayStatus, theme: &Theme) -> Color {
    status.theme_color(theme)
}

/// [`McpServerDisplayStatus::label`].
pub fn mcp_status_label(status: &McpServerDisplayStatus) -> &'static str {
    status.label()
}

// ── Session picker builders ──────────────────────────────────────────────────

/// Render a search bar from a [`PickerState`] using its grapheme-safe viewport.
pub fn render_picker_search_bar(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    state: &PickerState,
    show_hint: bool,
    bg: Option<Color>,
) {
    crate::views::picker::render_picker_search_bar(
        buf,
        area.x,
        area.y,
        area.width,
        theme,
        state,
        state.search_active,
        show_hint,
        bg,
    );
}

/// [`crate::views::session_picker::repo_name_from_cwd`].
pub fn repo_name_from_cwd(cwd: &str) -> String {
    crate::views::session_picker::repo_name_from_cwd(cwd)
}

/// [`crate::views::session_picker::filter_session_entries`].
pub fn filter_session_entries(entries: Option<&[SessionPickerEntry]>, query: &str) -> Vec<usize> {
    crate::views::session_picker::filter_session_entries(entries, query)
}

/// [`crate::views::session_picker::build_session_entry_data`].
pub fn build_session_entry_data(
    entries_data: &[SessionPickerEntry],
    filtered_indices: &[usize],
    state: &PickerState,
    content_width: u16,
) -> Vec<SessionEntryData> {
    crate::views::session_picker::build_session_entry_data(
        entries_data,
        filtered_indices,
        state,
        content_width,
    )
}

pub fn build_session_entry_data_at(
    entries_data: &[SessionPickerEntry],
    filtered_indices: &[usize],
    state: &PickerState,
    content_width: u16,
    frame: crate::motion::FrameStamp,
) -> Vec<SessionEntryData> {
    crate::views::session_picker::build_session_entry_data_at(
        entries_data,
        filtered_indices,
        state,
        content_width,
        chrono::DateTime::<chrono::Utc>::from(frame.wall_now()),
    )
}

/// [`crate::views::session_picker::build_grouped_picker_entries`].
pub fn build_grouped_picker_entries<'a>(
    entries_data: &'a [SessionPickerEntry],
    filtered_indices: &[usize],
    built: &'a [SessionEntryData],
    fields_vecs: &'a [Vec<PickerField<'a>>],
    state: &PickerState,
    current_repo: Option<&str>,
) -> (Vec<PickerEntry<'a>>, Vec<bool>) {
    crate::views::session_picker::build_grouped_picker_entries(
        entries_data,
        filtered_indices,
        built,
        fields_vecs,
        state,
        current_repo,
    )
}

// ── Scrollback committed frontier (minimal-mode commit bookkeeping) ──────────
//
// The `committed` marker lives on `ScrollbackEntry` so it survives
// `shift_remove`/`remove_from`; the scan cursor + expand ring
// live on `ScrollbackState`. Only minimal drives these — they are `pub(crate)`
// in `scrollback/*` and reached exclusively through the wrappers below.

/// Whether `entry` was already emitted to the terminal's native scrollback.
///
/// The committed frontier lives as an `EntryId` set on [`ScrollbackState`]
/// (survives entry reordering for free), so this looks the entry up by id.
pub fn is_committed(sb: &ScrollbackState, entry: &ScrollbackEntry) -> bool {
    sb.is_committed(entry.id)
}

/// [`ScrollbackState::commit_scan_cursor`].
pub fn commit_scan_cursor(sb: &ScrollbackState) -> usize {
    sb.commit_scan_cursor()
}

/// [`ScrollbackState::set_commit_scan_cursor`].
pub fn set_commit_scan_cursor(sb: &mut ScrollbackState, cursor: usize) {
    sb.set_commit_scan_cursor(cursor);
}

/// [`ScrollbackState::mark_committed`].
pub fn mark_committed(sb: &mut ScrollbackState, index: usize) {
    sb.mark_committed(index);
}

/// Entry whose native scrollback write failed during the current frame.
pub fn minimal_failed_frontier(sb: &ScrollbackState) -> Option<EntryId> {
    sb.minimal_failed_frontier()
}

/// Record or clear the native scrollback write failure for this frame.
pub fn set_minimal_failed_frontier(sb: &mut ScrollbackState, id: Option<EntryId>) {
    sb.set_minimal_failed_frontier(id);
}

/// [`ScrollbackState::record_committed_for_expand`].
pub fn record_committed_for_expand(sb: &mut ScrollbackState, id: EntryId) {
    sb.record_committed_for_expand(id);
}

// ── Test-only surface (minimal's unit tests, via the test-only helpers) ──

/// [`crate::app::agent_view::test_agent_view`].
#[cfg(any(test, feature = "test-support"))]
pub fn test_agent_view(session_id: Option<&str>, cwd: std::path::PathBuf) -> AgentView {
    crate::app::agent_view::test_agent_view(session_id, cwd)
}

/// Test-only Minimal frame fixture without a live ACP peer.
#[cfg(any(test, feature = "test-support"))]
pub fn test_minimal_app() -> AppView {
    let runtime = grow_runtime::RuntimeController::new(
        std::path::PathBuf::from("/tmp"),
        Some(std::env::temp_dir()),
        grow_runtime::RuntimeConfig::default(),
        None,
    );
    AppView::new(
        runtime,
        crate::stream::model_state::ModelState::default(),
        Vec::new(),
    )
}

/// Test-only: configure an unwired agent for Minimal's process-local behavior.
#[cfg(any(test, feature = "test-support"))]
pub fn set_agent_minimal_mode_for_test(v: &mut AgentView) {
    v.prompt.set_screen_mode(crate::app::ScreenMode::Minimal);
}

/// Test-only reconnect lifecycle seam used by pager-minimal regression tests.
#[cfg(any(test, feature = "test-support"))]
pub fn begin_agent_session_reload_for_test(v: &mut AgentView, generation: u64) {
    v.begin_session_reload(generation);
}

/// Test-only: flag that the reload delivered an authoritative full replay.
#[cfg(any(test, feature = "test-support"))]
pub fn mark_agent_reload_replay_seen_for_test(v: &mut AgentView) {
    v.mark_reload_replay_seen();
}

/// Test-only: resolve a reconnect reload window.
#[cfg(any(test, feature = "test-support"))]
pub fn finish_agent_session_reload_for_test(
    v: &mut AgentView,
    generation: u64,
    success: bool,
) -> bool {
    v.finish_session_reload(generation, success)
}

/// Test-only setter for `AgentView::extensions_modal`.
#[cfg(any(test, feature = "test-support"))]
pub fn set_extensions_modal(v: &mut AgentView, val: Option<ExtensionsModalState>) {
    v.extensions_modal = val;
}

/// Test-only setter for `AgentView::question_view`.
#[cfg(any(test, feature = "test-support"))]
pub fn set_question_view(v: &mut AgentView, val: Option<QuestionViewState>) {
    v.replace_question_view(val);
}

/// Test-only setter for the confirmed user-facing Behavior.
#[cfg(any(test, feature = "test-support"))]
pub fn set_behavior_mode_for_test(v: &mut AgentView, mode: BehaviorId) {
    v.session.behavior_mode = mode;
}

/// Test-only setter for the session's `GoalState` projection.
#[cfg(any(test, feature = "test-support"))]
pub fn set_goal_state_for_test(v: &mut AgentView, goal: Option<grow_runtime::GoalState>) {
    v.session.goal_state = goal
        .as_ref()
        .map(|g| crate::app::session::GoalDisplayState::from_runtime_goal(g, 0));
}

/// Test-only mutable access to `PromptWidget::suggestions`.
#[cfg(any(test, feature = "test-support"))]
pub fn prompt_suggestions_mut(pw: &mut PromptWidget) -> &mut SuggestionController {
    &mut pw.suggestions
}

/// Test-only setter for the active session's canonical permission mode.
#[cfg(any(test, feature = "test-support"))]
pub fn set_permission_mode_for_test(v: &mut AgentView, mode: grow_runtime::PermissionMode) {
    v.session.set_permission_mode_for_test(mode);
}

/// Test-only setter for the session foreground state.
#[cfg(any(test, feature = "test-support"))]
pub fn set_agent_state_for_test(v: &mut AgentView, state: crate::app::session::AgentState) {
    v.session.state = state;
}

/// Test-only setter for the session context projection.
#[cfg(any(test, feature = "test-support"))]
pub fn set_agent_context_for_test(v: &mut AgentView, context: grow_runtime::types::ContextInfo) {
    v.session.apply_full_context_info(context);
}

/// Test-only setter for the prompt input mode.
#[cfg(any(test, feature = "test-support"))]
pub fn set_agent_prompt_input_mode_for_test(
    v: &mut AgentView,
    mode: crate::app::agent_view::PromptInputMode,
) {
    v.prompt_input_mode = mode;
}

/// Test-only insertion into the session's scheduled-task projection.
#[cfg(any(test, feature = "test-support"))]
pub fn insert_scheduled_task_for_test(
    v: &mut AgentView,
    task: crate::app::session::ScheduledTaskInfo,
) {
    v.session.scheduled_tasks.insert(task.task_id.clone(), task);
}

/// Test-only setter for the thread-local `show_thinking_blocks` appearance
/// toggle. Thinking blocks render zero rows when this is off (the default), so
/// minimal's commit-height tests must force it on to exercise a thinking
/// block's committed height instead of getting an order-dependent 0.
#[cfg(any(test, feature = "test-support"))]
pub fn set_show_thinking_blocks(enabled: bool) {
    crate::appearance::cache::set_show_thinking_blocks(enabled);
}

#[cfg(any(test, feature = "test-support"))]
pub fn set_show_model_provider_for_test(enabled: bool) {
    crate::appearance::cache::set_show_model_provider(enabled);
}

#[cfg(any(test, feature = "test-support"))]
pub fn enqueue_model_control_for_test(
    v: &mut AgentView,
    model_id: grow_runtime::types::ModelId,
    effort: Option<grow_runtime::ReasoningEffort>,
) {
    let _ = v.session.enqueue_control(
        crate::app::session::PendingSessionControl::Model {
            model_id,
            effort,
            effort_patch: false,
        },
    );
}

#[cfg(any(test, feature = "test-support"))]
pub fn resolve_model_control_for_test(
    v: &mut AgentView,
    model_id: &grow_runtime::types::ModelId,
    effort: Option<grow_runtime::ReasoningEffort>,
) -> bool {
    v.session.models.set_current(model_id.clone(), effort);
    v.session.resolve_sampling_control(model_id, effort)
}

/// App-owned history deletion uses the same confirmation in both renderers.
pub fn session_deletion_open(app: &AppView) -> bool {
    app.session_deletion.is_some()
}
pub fn draw_session_deletion(app: &mut AppView, terminal: &mut crate::app::PagerTerminal) {
    let Some(deletion) = app.session_deletion.as_mut() else {
        return;
    };
    crate::render::draw::draw_frame(terminal, &mut app.cursor, |frame, _| {
        let area = frame.area();
        paint_session_deletion_or_exit(
            frame.buffer_mut(),
            area,
            deletion,
            app.exit_suspension.as_ref(),
        );
        (None, None)
    });
}

fn paint_session_deletion_or_exit(
    buf: &mut Buffer,
    area: Rect,
    deletion: &mut crate::app::root::dispatch::session::deletion::SessionDeletion,
    exit: Option<&crate::app::root::ExitSuspension>,
) {
    use ratatui::widgets::Widget;
    ratatui::widgets::Clear.render(area, buf);
    if let Some(exit) = exit {
        crate::app::root::paint_exit_suspension_notice(buf, area, exit);
    } else {
        deletion.render(buf, area);
    }
}

#[cfg(test)]
mod session_deletion_exit_tests {
    use super::*;
    use crate::app::{
        actions::{Action, Effect, TaskResult},
        root::{InputOutcome, dispatch::dispatch},
        session::AgentId,
    };
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn minimal_session_deletion_yields_to_global_exit_pending_and_failure() {
        let mut app = test_minimal_app();
        app.screen_mode = crate::app::ScreenMode::Minimal;
        app.agents.insert(
            AgentId(0),
            test_agent_view(Some("delete-target"), "/tmp".into()),
        );
        app.active_view = ActiveView::Agent(AgentId(0));
        dispatch(Action::DeleteCurrentSession, &mut app);
        assert!(app.session_deletion.is_some());
        let area = Rect::new(0, 0, 80, 18);
        let mut buf = Buffer::empty(area);
        paint_session_deletion_or_exit(
            &mut buf,
            area,
            app.session_deletion.as_mut().unwrap(),
            None,
        );
        let text = |buf: &Buffer| {
            buf.content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        assert!(text(&buf).contains("Delete session history?"));
        let quit = Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert!(matches!(app.handle_input(&quit), InputOutcome::Changed));
        let InputOutcome::Action(action) = app.handle_input(&quit) else {
            panic!("global quit survives deletion owner");
        };
        let effects = dispatch(action, &mut app);
        let [Effect::SuspendForExit { exit_id }] = effects.as_slice() else {
            panic!("runtime confirmation expected: {effects:?}");
        };
        paint_session_deletion_or_exit(
            &mut buf,
            area,
            app.session_deletion.as_mut().unwrap(),
            app.exit_suspension.as_ref(),
        );
        assert!(text(&buf).contains("Saving continues automatically"));
        assert!(!text(&buf).contains("Delete session history?"));
        dispatch(
            Action::TaskComplete(TaskResult::ExitSuspensionResolved {
                exit_id: exit_id.clone(),
                result: Err("test writer drain failed".into()),
            }),
            &mut app,
        );
        assert!(app.session_deletion.is_some());
        paint_session_deletion_or_exit(
            &mut buf,
            area,
            app.session_deletion.as_mut().unwrap(),
            app.exit_suspension.as_ref(),
        );
        let painted = text(&buf);
        assert!(painted.contains("Exit not confirmed"));
        assert!(painted.contains("r retry") && painted.contains("f force quit"));
        assert!(!painted.contains("Delete session history?"));
        assert!(matches!(
            app.handle_input(&Event::Key(KeyEvent::new(
                KeyCode::Char('r'),
                KeyModifiers::NONE
            ))),
            InputOutcome::Action(Action::RetryExitSuspension)
        ));
        assert!(matches!(
            app.handle_input(&Event::Key(KeyEvent::new(
                KeyCode::Char('f'),
                KeyModifiers::NONE
            ))),
            InputOutcome::Action(Action::ForceQuit)
        ));
    }
}
