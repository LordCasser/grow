//! Application actions, effects, and task results.
//!
//! This module defines the three enums that form the backbone of the
//! event→dispatch→effect pipeline:
//!
//! - [`Action`] — produced by input handling, consumed by dispatch (sync).
//! - [`Effect`] — produced by dispatch, consumed by the event loop (async).
//! - [`TaskResult`] — produced by spawned tasks, fed back into dispatch.

use super::session::AgentId;
use crate::event_model;
use crate::scrollback::entry::EntryId;
use grow_runtime::ReasoningEffort;
use grow_runtime::types::{
    ActionOutcome, HooksAction, HooksListResponse, ModelId, SearchSessionHit, SessionModelState,
    SessionUsageResponse,
};
pub use crate::views::usage_modal::SessionInfoResponse;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListScope {
    #[default]
    Cwd,
    Repo,
    All,
}

impl ListScope {
    pub fn is_relaxed(self) -> bool {
        matches!(self, Self::Repo | Self::All)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactRequestStatus {
    Completed,
    Scheduled,
    AlreadyRunning,
}

/// Synchronous, side-effect-free user intent.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Action {
    Quit,
    RestartForUpdate,
    RetryExitSuspension,
    ForceQuit,
    RelaunchInScreenMode {
        minimal: bool,
    },
    QuitConfirmed,
    NewSession,
    ChooseNewSessionMode,
    ExitSession,
    ExitSessionConfirmed,
    DeleteCurrentSession,
    OpenUrl(String),
    OpenLink(crate::render::osc8::LinkTarget),
    OpenNextLink,
    OpenPrevLink,
    FetchSessionList,
    PickSession(usize),
    PickSessionInWorktree(usize),
    CopySessionId(usize),
    CopyUsageModalValue(usize),
    ExpandSessionCard {
        session_id: String,
    },
    ShowSessionPicker {
        query: String,
    },
    SessionPickerClosed,
    NewWorktreeSession {
        load_session_id: Option<String>,
        label: Option<String>,
        git_ref: Option<String>,
    },
    OpenNewWorktreeDialog,
    LoadSession(String, Option<std::path::PathBuf>),
    NewSessionWithId(String),
    StartupForkSession {
        parent_session_id: String,
        parent_cwd: Option<std::path::PathBuf>,
        new_session_id: Option<String>,
    },
    SendPrompt(String),
    SubmitFollowUp(String),
    QueryAdvisoryReplyAdmission {
        source_session_id: String,
        tool_call_id: String,
    },
    SubmitAdvisoryReply {
        source_session_id: String,
        tool_call_id: String,
        text: String,
    },
    SendSlashCommandPreservingDraft(String),
    Interject {
        text: String,
        images: Vec<crate::prompt_images::PastedImage>,
    },
    SteerPrompt {
        text: String,
        images: Vec<crate::prompt_images::PastedImage>,
        expected_turn_id: Option<String>,
        prompt_id: Option<String>,
    },
    SendBashCommand(String),
    ShowUndoTip,
    ShowPlanNudge,
    ShowWordSelectTip,
    AcceptWordSelectTip,
    DrainQueue,
    QueueRemoveShared {
        id: String,
        expected_version: u64,
        edit_id: Option<String>,
    },
    QueueReorderShared {
        ordered_ids: Vec<String>,
    },
    QueueClearShared,
    QueueEditShared {
        id: String,
        expected_version: u64,
        edit_id: String,
        new_text: String,
    },
    QueueInterjectShared {
        id: String,
        expected_version: u64,
        new_text: Option<String>,
    },
    FocusPrompt,
    FocusScrollback,
    ClearPrompt,
    OpenScrollbackSearch(Option<String>),
    SelectNext,
    SelectPrev,
    NextTurn,
    PrevTurn,
    NextResponse,
    PrevResponse,
    ScrollUp(u16),
    ScrollDown(u16),
    GotoTop,
    GotoBottom,
    HalfPageUp,
    HalfPageDown,
    PageUp,
    PageDown,
    Collapse,
    Expand,
    ToggleFold,
    ToggleExpandAll,
    ExpandAllThinking,
    ToggleRaw,
    ToggleMouseCapture,
    ToggleScrollDebugHud,
    ToggleFpsHud,
    ToggleScrollLog,
    ShowDebugStatus,
    CopyBlockContent,
    CopyAssistantMessage {
        n: usize,
        file_path: Option<std::path::PathBuf>,
    },
    ExportConversation {
        file_path: Option<std::path::PathBuf>,
    },
    OpenTranscriptPager,
    MinimalExpandLast,
    CopyBlockMeta,
    OpenBlockViewer,
    OpenExtensionsModal {
        tab: crate::views::extensions_modal::ExtensionsTab,
        trigger: diagnostics::events::ExtensionsModalTrigger,
    },
    OpenConfigAgentsModal(Option<crate::views::agents_modal::AgentsTab>),
    McpSetupSubmit {
        server_name: String,
        values: std::collections::HashMap<String, String>,
    },
    ReloadSkills,
    RefreshMcpList,
    ExecuteHooksAction(HooksAction),
    ExecuteHooksActionScoped {
        action: HooksAction,
        scope: grow_runtime::OverrideScopeKind,
    },
    ResetHookOverride {
        hook_name: String,
    },
    UpsertMcpServer {
        name: String,
        config: Box<config_types::McpServerConfig>,
    },
    DeleteMcpServer {
        server_name: String,
    },
    ToggleMcpServer {
        server_name: String,
        enabled: bool,
        scope: grow_runtime::OverrideScopeKind,
    },
    ResetMcpServerOverride {
        server_name: String,
    },
    ToggleSkill {
        skill_name: String,
        enabled: bool,
        scope: grow_runtime::OverrideScopeKind,
    },
    ResetSkillOverride {
        skill_name: String,
    },
    ToggleMcpTool {
        server_name: String,
        tool_name: String,
        enabled: bool,
        scope: grow_runtime::OverrideScopeKind,
    },
    ResetMcpToolOverride {
        server_name: String,
        tool_name: String,
    },
    NextModel,
    SwitchModel {
        model_id: ModelId,
        effort: Option<ReasoningEffort>,
    },
    PatchEffort {
        model_id: ModelId,
        effort: ReasoningEffort,
    },
    SwitchAgent {
        agent_name: String,
    },
    OpenCommandPicker {
        command: String,
        args_query: String,
    },
    CancelTurn,
    CancelTurnChoice(crate::views::modal::CancelTurnChoice),
    GoalInterruptChoice(crate::views::modal::GoalInterruptChoice),
    KillBgTask(String),
    KillSubagent(String),
    SteerSubagent {
        subagent_id: String,
        message: String,
    },
    SessionLimits(Option<grow_runtime::SessionLimitsPatch>),
    CancelScheduledTask(String),
    /// Harmless notice in Grow v3: Solaris Async ReAct runs tools asynchronously.
    DemoteToBackground,
    RequestBundleStatus,
    ViewCatalogEntry {
        kind: String,
        name: String,
    },
    SetPermissionMode(PermissionModeKind),
    SetDefaultPermissionMode(PermissionModeKind),
    SetSubagentPermissionMode(grow_runtime::permission::RequestPermissionMode),
    ToggleMultiline,
    SetMultilineMode(bool),
    OpenHistorySearch,
    SetRenderMermaid(crate::appearance::RenderMermaid),
    SetShowModelProvider(bool),
    ToggleVimMode,
    SetVimMode(bool),
    SetRememberToolApprovals(bool),
    SetAskUserQuestionTimeoutEnabled(bool),
    SetAskUserQuestionAllowNonBlocking(bool),
    SetKeepTextSelection(crate::appearance::TextSelection),
    SetScrollSpeed(i64),
    SetScrollMode(crate::appearance::ScrollMode),
    SetInvertScroll(bool),
    SetScrollLines(i64),
    SetShowThinkingBlocks(bool),
    SetGroupToolVerbs(bool),
    SetPromptSuggestions(bool),
    SetRespectManualFolds(bool),
    SetEditExpandedByDefault(bool),
    SetDefaultSelectedPermission(String),
    SetHunkTrackerMode(String),
    SetScreenMode(String),
    ToggleTimestamps,
    ToggleCompactMode,
    SetCompactMode(bool),
    SetTimestamps(bool),
    SetTimeline(bool),
    SetPageFlipOnSend(bool),
    SetCombineQueuedPrompts(bool),
    SetSimpleMode(bool),
    SetContextualHintUndo(bool),
    SetContextualHintPlanMode(bool),
    SetContextualHintImageInput(bool),
    SetContextualHintSendNow(bool),
    SetContextualHintSmallScreen(bool),
    SetContextualHintWordSelect(bool),
    SetContextualHintSshWrap(bool),
    SetTheme(String),
    SetAutoDarkTheme(String),
    SetAutoLightTheme(String),
    SetDefaultModel(ModelId),
    ClearDefaultModel,
    SetMaxThoughtsWidth(i64),
    SetForkSecondaryModel(ModelId),
    ClearForkSecondaryModel,
    SetShowTips(bool),
    SetAutoUpdate(bool),
    SetDisplayRefreshAutoCadence(bool),
    PreviewTheme(String),
    PreviewAutoDarkTheme(String),
    PreviewAutoLightTheme(String),
    OpenSettings,
    OpenSettingsFocus {
        key: &'static str,
    },
    OpenCommandPalette,
    OpenShortcutsHelp,
    OpenHowtoGuides,
    OpenTutorial,
    OpenResetConfirm {
        key: crate::settings::SettingKey,
    },
    ConfirmResetSetting {
        choice: crate::views::modal::ResetSettingsResult,
    },
    DumpInputLog,
    PermissionSelect(event_model::PermissionOptionId),
    PermissionFollowup(String),
    PermissionCancel,
    TrustFolder,
    TaskComplete(TaskResult),
    ShowSessionInfo,
    ShowReleaseNotes {
        title: String,
        content: String,
    },
    RenameSession {
        title: String,
    },
    ShowContextInfo,
    ShowUsage,
    ShowQueue,
    ShowTasks,
    ShowPlan,
    ReviewRetainedPlan,
    CheckPlanApprovalDecision,
    SetBehaviorThenPrompt {
        mode: tools::types::BehaviorId,
        prompt: Option<String>,
    },
    SetBehaviorMode(tools::types::BehaviorId),
    SendBtw(String),
    SendRecap {
        auto: bool,
    },
    PickContentSession {
        session_id: String,
        cwd: String,
    },
    PickContentSessionInWorktree {
        session_id: String,
        cwd: String,
    },
    DeleteSession {
        session_id: String,
        cwd: String,
    },
    TriggerDeepSearch,
    ForceDeepSearch,
    Fork(crate::slash::commands::fork::ForkArgs),
    ForkAnswered {
        worktree: bool,
        directive: Option<String>,
        persist_mode: Option<crate::app::root::WorktreeMode>,
    },
    NewSessionAnswered {
        worktree: bool,
        persist_mode: Option<crate::app::root::WorktreeMode>,
    },
    DoctorFixConfirmed {
        target: DoctorFixTarget,
        plan: Box<crate::diagnostics::FixPlan>,
    },
    DoctorFixCancelled(DoctorFixTarget),
    ProjectSelected {
        path: std::path::PathBuf,
        stashed_prompt: String,
        disable_picker: bool,
    },
    OpenDashboard,
    ExitDashboard,
    DashboardAttach(crate::views::dashboard::DashboardRowId),
    DashboardDispatch {
        text: String,
        attach: bool,
    },
    DashboardDispatchSlash {
        text: String,
    },
    DashboardTogglePin,
    DashboardBeginRename,
    DashboardCommitRename,
    DashboardCancelRename,
    DashboardStop,
    DashboardDelete,
    DashboardCycleMode,
    DashboardToggleGrouping,
    DashboardSetFilter(crate::views::dashboard::FilterValue),
    DashboardSelectNext,
    DashboardSelectPrev,
    DashboardReorderUp,
    DashboardReorderDown,
    DashboardOverlayExit,
    DashboardOverlayPrev,
    DashboardOverlayNext,
    StopSessionWork,
    CloseCurrentSession,
    ConfirmSessionDelete,
    CancelSessionDelete,
    DashboardToggleWorktree,
    DashboardOpenShortcutsHelp,
    DashboardCloseShortcutsHelp,
    DashboardFocusNewAgentButton,
    DashboardCreateNewAgentWithDetail,
    DashboardOpenLocationPicker,
    DashboardCloseLocationPicker,
    DashboardChangeLocation {
        input: String,
    },
    DashboardConfirmWorktree {
        label: Option<String>,
    },
    OpenTrajectory,
    SuspendForEditor {
        path: std::path::PathBuf,
        refresh_agents_modal: Option<crate::views::agents_modal::AgentsTab>,
    },
    EditPromptExternal,
    ToggleGoalDetail,
    Rewind,
    RewindShowPicker,
    RewindPickerSelect(usize),
    RewindSelectMode(crate::views::rewind::RewindMode, usize),
    RewindConfirm(usize, crate::views::rewind::RewindMode),
    RewindConversationOnlyConfirm(usize),
    RewindCancelOffer,
    RewindDismiss,
    RewindBackToModeSelect,
    RewindDismissError,
    InlineEditSubmit,
    JumpShowPicker,
    JumpPickerSelect(EntryId),
    JumpDismiss,
}

/// Canonical permission-mode state for the `permission_mode` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionModeKind {
    Ask,
    Auto,
    AlwaysApprove,
}

impl PermissionModeKind {
    pub fn as_canonical(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::AlwaysApprove => "always-approve",
        }
    }

    pub fn as_runtime(self) -> grow_runtime::PermissionMode {
        match self {
            Self::Ask => grow_runtime::PermissionMode::Ask,
            Self::Auto => grow_runtime::PermissionMode::Auto,
            Self::AlwaysApprove => grow_runtime::PermissionMode::AlwaysApprove,
        }
    }

    pub fn from_runtime(mode: grow_runtime::PermissionMode) -> Self {
        match mode {
            grow_runtime::PermissionMode::Ask => Self::Ask,
            grow_runtime::PermissionMode::Auto => Self::Auto,
            grow_runtime::PermissionMode::AlwaysApprove => Self::AlwaysApprove,
        }
    }

    pub fn is_always_approve(self) -> bool {
        matches!(self, Self::AlwaysApprove)
    }

    pub fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::Auto => "Auto",
            Self::AlwaysApprove => "Always Approve",
        }
    }

    pub fn from_canonical(s: &str) -> Option<Self> {
        match s {
            "ask" => Some(Self::Ask),
            "auto" => Some(Self::Auto),
            "always-approve" => Some(Self::AlwaysApprove),
            _ => None,
        }
    }
}

#[cfg(test)]
mod permission_mode_kind_tests {
    use super::PermissionModeKind;

    #[test]
    fn auto_is_distinct_from_always_approve() {
        let auto = PermissionModeKind::Auto;
        assert_eq!(auto.as_canonical(), "auto");
        assert!(!auto.is_always_approve());
        assert!(auto.is_auto());
        assert_eq!(
            PermissionModeKind::from_canonical("auto"),
            Some(PermissionModeKind::Auto)
        );
        assert_ne!(
            PermissionModeKind::Auto.as_canonical(),
            PermissionModeKind::AlwaysApprove.as_canonical()
        );
    }

    #[test]
    fn permission_mode_choices_include_auto_in_catalog() {
        for c in ["ask", "auto", "always-approve"] {
            assert!(
                PermissionModeKind::from_canonical(c).is_some(),
                "catalog canonical {c} must parse"
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelTrigger {
    Esc,
    CtrlC,
    Mouse,
}

impl CancelTrigger {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Esc => "esc",
            Self::CtrlC => "ctrl_c",
            Self::Mouse => "mouse",
        }
    }
}

#[derive(Debug, Clone)]
pub enum ClipboardPasteTarget {
    AgentPrompt {
        agent_id: AgentId,
        images_dir: Option<std::path::PathBuf>,
    },
    DashboardDispatch,
}

impl ClipboardPasteTarget {
    pub fn surface_str(&self) -> &'static str {
        match self {
            Self::AgentPrompt { .. } => "agent",
            Self::DashboardDispatch => "dashboard",
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ClipboardTextRead {
    Success(Option<String>),
    Failed,
}

impl ClipboardTextRead {
    pub fn from_result<E>(result: Result<Option<String>, E>) -> Self {
        match result {
            Ok(text) => Self::Success(text),
            Err(_) => Self::Failed,
        }
    }

    pub fn as_deref(&self) -> Option<&str> {
        match self {
            Self::Success(text) => text.as_deref(),
            Self::Failed => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardTextInsertion {
    Inserted,
    Empty,
    Failed,
}

#[derive(Debug, Clone)]
pub enum ClipboardPasteSource {
    ClipboardKey {
        text: ClipboardTextRead,
        tip_showing: bool,
    },
    BracketedDeferred { text: String },
    BracketedInserted {
        text: String,
        insertion: ClipboardTextInsertion,
    },
}

impl ClipboardPasteSource {
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::ClipboardKey { text, .. } => text.as_deref(),
            Self::BracketedDeferred { text } | Self::BracketedInserted { text, .. } => Some(text),
        }
    }

    pub fn is_clipboard_key(&self) -> bool {
        matches!(self, Self::ClipboardKey { .. })
    }

    pub fn is_bracketed(&self) -> bool {
        !self.is_clipboard_key()
    }

    pub fn tip_showing(&self) -> bool {
        matches!(
            self,
            Self::ClipboardKey {
                tip_showing: true,
                ..
            }
        )
    }

    pub fn text_read_failed(&self) -> bool {
        matches!(
            self,
            Self::ClipboardKey {
                text: ClipboardTextRead::Failed,
                ..
            }
        )
    }

    pub fn text_to_insert_on_miss(&self) -> Option<&str> {
        match self {
            Self::ClipboardKey { text, .. } => text.as_deref(),
            Self::BracketedDeferred { text } => Some(text),
            Self::BracketedInserted { .. } => None,
        }
    }

    pub fn file_url_text_on_miss<'a>(&self, urls: &'a str) -> Option<&'a str> {
        if self.text().is_some_and(|text| !text.trim().is_empty()) || urls.trim().is_empty() {
            None
        } else {
            Some(urls)
        }
    }

    pub fn synchronous_insertion(&self) -> Option<ClipboardTextInsertion> {
        match self {
            Self::BracketedInserted { insertion, .. } => Some(*insertion),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClipboardPasteContext {
    pub target: ClipboardPasteTarget,
    pub source: ClipboardPasteSource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardPasteFailure {
    TextRead,
    AttachmentRead,
    TargetInsertion,
    AlreadyReported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardPasteCompletion {
    Handled,
    FullMiss,
    Dropped,
    Failed(ClipboardPasteFailure),
}

pub fn reduce_clipboard_paste_completion(
    source: &ClipboardPasteSource,
    attachment: ClipboardPasteCompletion,
    file: Option<ClipboardPasteCompletion>,
    text: Option<ClipboardTextInsertion>,
) -> ClipboardPasteCompletion {
    match attachment {
        ClipboardPasteCompletion::FullMiss => {}
        other => return other,
    }
    if let Some(file) = file {
        return file;
    }
    if source.text_read_failed() {
        return ClipboardPasteCompletion::Failed(ClipboardPasteFailure::TextRead);
    }
    if let Some(insertion) = text.or(source.synchronous_insertion()) {
        return match insertion {
            ClipboardTextInsertion::Inserted => ClipboardPasteCompletion::Handled,
            ClipboardTextInsertion::Empty => ClipboardPasteCompletion::FullMiss,
            ClipboardTextInsertion::Failed => {
                ClipboardPasteCompletion::Failed(ClipboardPasteFailure::TargetInsertion)
            }
        };
    }
    ClipboardPasteCompletion::FullMiss
}

#[derive(Debug)]
pub enum ProbedAttachment {
    Image(crate::prompt_images::PastedImage),
    PersistFailed(String),
    NoRaster,
    ProbeDropped,
    ProbeFailed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DoctorFixTarget {
    pub agent_id: AgentId,
    pub session_id: Option<event_model::SessionId>,
    pub session_binding_epoch: u32,
    pub cwd: std::path::PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSessionDelete {
    Stay,
    Welcome,
    Dashboard,
}

#[derive(Debug, Clone)]
pub enum CompleteTranscriptPurpose {
    Export {
        file_path: Option<std::path::PathBuf>,
    },
    CopyAssistant {
        n: usize,
        file_path: Option<std::path::PathBuf>,
    },
    Pager,
}

#[derive(Debug)]
pub enum CompleteTranscriptOutput {
    Markdown(String),
    AssistantMessage(String),
    PagerPath(tempfile::TempPath),
}

#[derive(Debug)]
pub enum Effect {
    /// Resolve an interactive permission / question / plan-approval prompt in `grow-runtime`.
    ResolveInteraction {
        interaction_id: String,
        resolution: grow_runtime::InteractionResolution,
    },
    ReviewRetainedPlan {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        submission_id: u64,
        decision_id: String,
    },
    QueryPlanDecisionStatus {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        submission_id: u64,
        decision_id: String,
    },
    QueryPlanArtifact {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        request_id: u64,
    },
    WriteTranscriptFile {
        id: u64,
        request: crate::app::transcript_file_writes::TranscriptFileWrite,
    },
    WriteMinimalTranscriptSnapshot {
        generation: u64,
        owner: crate::minimal_api::TranscriptOwner,
        content: String,
    },
    CreateSession {
        agent_id: AgentId,
        cwd: std::path::PathBuf,
        model_id: Option<ModelId>,
        preferred_session_id: Option<String>,
    },
    LaunchTrajectory {
        agent_id: AgentId,
        session_id: event_model::SessionId,
    },
    SetWorkingDir {
        path: std::path::PathBuf,
    },
    FetchProjectPickerRecents {
        agent_id: AgentId,
        picker_id: String,
    },
    FetchDashboardLocationCandidates {
        base_cwd: std::path::PathBuf,
        picker_id: String,
    },
    CreateWorktreeSession {
        agent_id: AgentId,
        load_session_id: Option<String>,
        label: Option<String>,
        git_ref: Option<String>,
        model_id: Option<ModelId>,
        preferred_session_id: Option<String>,
    },
    LoadSession {
        agent_id: AgentId,
        session_id: String,
        session_cwd: Option<std::path::PathBuf>,
    },
    /// Synchronize `RuntimeController`'s focused session ID when switching between already-open tabs.
    FocusSession {
        session_id: event_model::SessionId,
    },
    /// Fetch and project a paginated history slice off the UI thread (`spawn_blocking`).
    ReadHistoryPage {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        conversation_id: String,
        generation: u64,
        request_id: u64,
        query: grow_runtime::HistoryPageQuery,
        max_bytes: Option<usize>,
        appearance: std::sync::Arc<crate::appearance::AppearanceConfig>,
        cwd: Option<std::path::PathBuf>,
    },
    /// Fetch the lightweight turn catalog for timeline rail ticks, hover previews, and jumps.
    ReadHistoryTimeline {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        conversation_id: String,
        generation: u64,
    },
    ReadChildSeedHistory {
        request: crate::app::subagent::ChildSeedHistoryRequest,
    },
    ReadCompleteTranscript {
        agent_id: AgentId,
        root_agent_id: AgentId,
        root_binding_epoch: u32,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        purpose: CompleteTranscriptPurpose,
    },
    ResyncSession {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        cwd: std::path::PathBuf,
        generation: u64,
        timeout: Option<std::time::Duration>,
        permission_mode: grow_runtime::PermissionMode,
    },
    FetchSessionList {
        cwd: std::path::PathBuf,
        query: Option<String>,
        seq: u64,
        kind_filter: Option<Vec<String>>,
    },
    DebounceSessionSearch {
        query: String,
        seq: u64,
    },
    FetchRoster,
    FetchDashboardSessions,
    LoadCardDetail {
        session_id: String,
        cwd: String,
        generation: u64,
    },
    SendPrompt {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        text: String,
        prompt_id: String,
        skill_token_ranges: Vec<std::ops::Range<usize>>,
    },
    SendBashCommand {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        command: String,
        prompt_id: String,
    },
    CancelTurn {
        session_id: event_model::SessionId,
        cancel_subagents: bool,
        pause_goal: bool,
        trigger: Option<CancelTrigger>,
        rewind_if_pristine: bool,
    },
    Compact {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        user_context: Option<String>,
        track_foreground: bool,
    },
    KillBgTask {
        session_id: event_model::SessionId,
        task_id: String,
    },
    KillSubagent {
        session_id: event_model::SessionId,
        subagent_id: String,
    },
    SteerSubagent {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        subagent_id: String,
        message: String,
    },
    SessionLimits {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        patch: Option<grow_runtime::SessionLimitsPatch>,
    },
    DeleteScheduledTask {
        session_id: event_model::SessionId,
        task_id: String,
    },
    SwitchModel {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        control_token: super::session::SessionControlToken,
        model_id: ModelId,
        effort: Option<ReasoningEffort>,
        effort_patch: bool,
    },
    SwitchAgent {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        control_token: super::session::SessionControlToken,
        agent_name: String,
    },
    PersistProjectPickerDisabled {
        disabled: bool,
    },
    PersistDashboard(crate::views::dashboard::PersistedDashboard),
    PersistWorktreeMode {
        mode: crate::app::root::WorktreeMode,
        config_key: &'static str,
    },
    PersistPreferredModel {
        model_id: ModelId,
        reasoning_effort: Option<ReasoningEffort>,
    },
    NotifySessionPermissionMode {
        canonical: &'static str,
        session_id: event_model::SessionId,
    },
    PersistSetting {
        key: crate::settings::SettingKey,
        value: crate::settings::SettingValue,
        rollback_value: crate::settings::SettingValue,
    },
    SendPromptBlocks {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        blocks: Vec<event_model::ContentBlock>,
        images: Vec<crate::prompt_images::PastedImage>,
        prompt_id: String,
    },
    TogglePlanMode {
        session_id: event_model::SessionId,
    },
    QueueRemove {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        id: String,
        expected_version: u64,
        edit_id: Option<String>,
    },
    QueueReorder {
        session_id: event_model::SessionId,
        ordered_ids: Vec<String>,
    },
    QueueClear {
        session_id: event_model::SessionId,
    },
    QueueEdit {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        id: String,
        expected_version: u64,
        edit_id: String,
        new_text: String,
    },
    QueueHoldEdit {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        id: String,
        expected_version: u64,
        edit_id: String,
        binding_epoch: u32,
    },
    QueueReleaseEdit {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        id: String,
        expected_version: u64,
        edit_id: String,
    },
    QueueInterject {
        session_id: event_model::SessionId,
        expected_turn_id: String,
        id: String,
        expected_version: u64,
        new_text: Option<String>,
    },
    SwitchBehavior {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        control_token: crate::app::session::SessionControlToken,
        mode: tools::types::BehaviorId,
    },
    FetchPromptHistory {
        agent_id: AgentId,
        cwd: std::path::PathBuf,
        session_id: String,
    },
    FetchSessionAgentName {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        revision: u64,
    },
    LoadAgentsModal {
        agent_id: AgentId,
        cwd: std::path::PathBuf,
        load_token: u64,
    },
    LoadSwitchAgentCatalog {
        agent_id: AgentId,
        cwd: std::path::PathBuf,
        request_token: u64,
        binding_epoch: u32,
        session_id: Option<event_model::SessionId>,
    },
    FetchMcpsList {
        agent_id: AgentId,
        session_id: event_model::SessionId,
    },
    McpSetupSubmit {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        server_name: String,
        values: std::collections::HashMap<String, String>,
    },
    FetchHooksList {
        agent_id: AgentId,
        session_id: event_model::SessionId,
    },
    HooksAction {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        action: HooksAction,
    },
    HooksActionScoped {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        action: HooksAction,
        scope: grow_runtime::OverrideScopeKind,
    },
    ResetHookOverride {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        hook_name: String,
    },
    FetchSkillsList {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
    },
    ToggleSkill {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        skill_name: String,
        enabled: bool,
        scope: grow_runtime::OverrideScopeKind,
    },
    ResetSkillOverride {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        skill_name: String,
    },
    UpsertMcpServer {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        name: String,
        config: Box<config_types::McpServerConfig>,
    },
    DeleteMcpServer {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        server_name: String,
    },
    ToggleMcpServer {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        server_name: String,
        enabled: bool,
        scope: grow_runtime::OverrideScopeKind,
    },
    ResetMcpServerOverride {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        server_name: String,
    },
    ToggleMcpTool {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        server_name: String,
        tool_name: String,
        enabled: bool,
        scope: grow_runtime::OverrideScopeKind,
    },
    ResetMcpToolOverride {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        server_name: String,
        tool_name: String,
    },
    ShowSessionInfo {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        revision: u64,
        show_resolved_model: bool,
        nonce: u64,
    },
    ShowContextInfo {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        session_binding_epoch: u32,
        nonce: u64,
    },
    FetchBundleStatus,
    FetchCatalogEntry {
        kind: String,
        name: String,
    },
    RefreshAvailableCommands {
        agent_id: AgentId,
        session_id: event_model::SessionId,
    },
    SendBtw {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        question: String,
        minimal_request_id: Option<uuid::Uuid>,
    },
    SendRecap {
        session_id: event_model::SessionId,
        auto: bool,
        away_period_id: Option<uuid::Uuid>,
    },
    SendInterject {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        expected_turn_id: String,
        text: String,
        interjection_id: String,
        blocks: Option<Vec<event_model::ContentBlock>>,
        images: Vec<crate::prompt_images::PastedImage>,
    },
    ExecuteSlashCommand {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        request: crate::slash::HostCommandRequest,
    },
    QueryPromptStatus {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        query_generation: u64,
        prompt_id: Option<String>,
    },
    ReadyInputIntent {
        send: Box<Effect>,
    },
    RegisterActiveSession {
        session_id: event_model::SessionId,
        cwd: String,
    },
    UnregisterActiveSession {
        session_id: event_model::SessionId,
    },
    CloseSession {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
    },
    Quit,
    SuspendForExit {
        exit_id: String,
    },
    RenameSession {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        title: String,
        cwd: std::path::PathBuf,
    },
    DeleteSession {
        session_id: String,
        cwd: String,
        after: AfterSessionDelete,
        bindings: Vec<(AgentId, u32)>,
    },
    DeepSearchSessions {
        query: String,
        seq: u64,
    },
    ForkSession {
        agent_id: AgentId,
        parent_session_id: event_model::SessionId,
        parent_cwd: std::path::PathBuf,
        parent_is_worktree: bool,
        new_session_id: Option<String>,
    },
    HydrateSessionTitleFromDisk {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        cwd: std::path::PathBuf,
    },
    FetchRewindPoints {
        request_id: uuid::Uuid,
        agent_id: AgentId,
        session_id: event_model::SessionId,
    },
    RewindPreview {
        request_id: uuid::Uuid,
        agent_id: AgentId,
        session_id: event_model::SessionId,
        target_prompt_index: usize,
        mode: crate::views::rewind::RewindMode,
    },
    RewindExecute {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        session_binding_epoch: u32,
        target_prompt_index: usize,
        mode: crate::views::rewind::RewindMode,
    },
    FetchSessionUsage {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        nonce: u64,
    },
    DebounceSuggestions {
        agent_id: AgentId,
        generation: u64,
    },
    FetchShellSuggestions {
        agent_id: AgentId,
        text: String,
        cursor: usize,
        cwd: String,
        generation: u64,
        limit: usize,
        include_ai: bool,
        ai_model: Option<String>,
        session_id: Option<String>,
        token_only: bool,
    },
    FetchPromptSuggestion {
        agent_id: AgentId,
        generation: u64,
        model: Option<String>,
        session_id: Option<String>,
    },
    ProbeClipboardAttachment {
        ctx: ClipboardPasteContext,
        change_count: Option<u64>,
    },
    PreparePromptImagePreview {
        preparation: crate::prompt_images::PromptImagePreviewPreparation,
    },
    LoadImageViewer {
        agent_id: AgentId,
        child_session_id: Option<String>,
        owner_id: u64,
        source: crate::prompt_images::ImageViewerLoadSource,
        protocol: crate::terminal::image::GraphicsProtocol,
    },
    PrepareDoctor {
        target: DoctorFixTarget,
        input: Box<crate::app::doctor::DoctorReportInput>,
        permit: tokio::sync::OwnedSemaphorePermit,
        terminal: crate::terminal::TerminalContext,
        request: crate::slash::command::DoctorRequest,
    },
    ApplyDoctorFix {
        target: DoctorFixTarget,
        plan: Box<crate::diagnostics::FixPlan>,
    },
}

impl Effect {
    pub(crate) fn prompt_rpc_identity(
        &self,
    ) -> Option<(AgentId, &event_model::SessionId, &str, Option<&str>)> {
        match self {
            Self::SendPrompt {
                agent_id,
                session_id,
                prompt_id,
                ..
            }
            | Self::SendPromptBlocks {
                agent_id,
                session_id,
                prompt_id,
                ..
            } => Some((*agent_id, session_id, prompt_id, None)),
            Self::SendInterject {
                agent_id,
                session_id,
                expected_turn_id,
                interjection_id,
                ..
            } => Some((
                *agent_id,
                session_id,
                interjection_id,
                Some(expected_turn_id.as_str()),
            )),
            _ => None,
        }
    }

    pub(crate) fn checkpoint_fallback(&self) -> Option<(String, bool)> {
        match self {
            Self::SendInterject {
                text,
                images,
                blocks,
                ..
            } => Some((text.clone(), !images.is_empty() || blocks.is_some())),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub enum SubagentKillOutcome {
    StoppedLive,
    NothingLive { status: Option<String> },
    RpcFailed,
}

#[derive(Debug, Clone)]
pub enum DoctorPlanningOutcome {
    Report(String),
    Listing(String),
    Plan(Box<crate::diagnostics::FixPlan>),
    RunLocally(String),
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PromptStatusWire {
    Unknown,
    Absent,
    TimedOut,
    Settling,
    Unavailable {
        reason: String,
    },
    InvalidEvidence {
        reason: String,
    },
    Queued {
        position: usize,
        queue_version: u64,
    },
    Running {
        turn_start_ms: u64,
    },
    Terminal {
        stop_reason: String,
        agent_result: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlRpcOutcome {
    AuthoritativeUpdatePending,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlRequestFailure {
    pub session_missing: bool,
    pub message: String,
    pub terminal_published: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueControlOperation {
    Hold,
    Save,
    Release,
    Remove,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueControlWire {
    pub applied: bool,
    pub version: Option<u64>,
    pub reason: Option<String>,
}

/// Off-thread projected history page ready to merge into `AgentView.scrollback`.
#[derive(Debug)]
pub struct ProjectedHistoryPage {
    pub scrollback: crate::scrollback::state::ScrollbackState,
    pub total_messages: usize,
    pub oldest_index: Option<u64>,
    pub newest_index: Option<u64>,
    pub has_older: bool,
    pub has_newer: bool,
    /// Solaris message indices of non-synthetic user turns inside this page, in display order.
    pub turn_message_indices: Vec<u64>,
    pub message_count: usize,
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum TaskResult {
    InteractionResolved {
        interaction_id: String,
        error: Option<String>,
    },
    ExitSuspensionResolved {
        exit_id: String,
        result: Result<(), String>,
    },
    RetainedPlanReviewed {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        result: Result<String, String>,
    },
    PlanApprovalDecisionStatusResolved {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        submission_id: u64,
        decision_id: String,
        result: Result<serde_json::Value, String>,
    },
    PlanArtifactResolved {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        request_id: u64,
        result: Result<
            tools::implementations::grow_build::plan_control::PlanArtifactQueryResponse,
            String,
        >,
    },
    TranscriptFileWritten {
        id: u64,
        agent_id: AgentId,
        session_id: Option<event_model::SessionId>,
        result: Result<String, String>,
    },
    MinimalTranscriptSnapshotWritten {
        generation: u64,
        owner: crate::minimal_api::TranscriptOwner,
        result: Result<tempfile::TempPath, String>,
    },
    SessionCreated {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        models: Option<SessionModelState>,
        behavior: Option<grow_runtime::BehaviorId>,
        snapshot: Option<Box<grow_runtime::SessionRuntimeSnapshot>>,
    },
    SessionFailed {
        agent_id: AgentId,
        error: String,
    },
    PromptStatusResolved {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        query_generation: u64,
        prompt_id: Option<String>,
        response_session_id: Option<String>,
        response_control_epoch: Option<String>,
        observation_source: Option<String>,
        status: Result<PromptStatusWire, String>,
    },
    InputIntentCheckpointed {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        prompt_id: String,
        send: Box<Effect>,
        result: Result<(), String>,
    },
    QueueControlResolved {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        operation: QueueControlOperation,
        id: String,
        expected_version: u64,
        edit_id: Option<String>,
        result: Result<QueueControlWire, String>,
    },
    WorktreeSessionCreated {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        worktree_path: std::path::PathBuf,
        session_cwd: std::path::PathBuf,
        models: Option<SessionModelState>,
        behavior: Option<grow_runtime::BehaviorId>,
        snapshot: Option<Box<grow_runtime::SessionRuntimeSnapshot>>,
    },
    WorktreeForked {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        worktree_path: std::path::PathBuf,
        session_cwd: std::path::PathBuf,
        code_restored: bool,
        restore_summary: Option<String>,
    },
    WorktreeSessionFailed {
        agent_id: AgentId,
        error: String,
    },
    SessionLoaded {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        models: Option<SessionModelState>,
        code_restored: bool,
        restore_summary: Option<String>,
        behavior: Option<grow_runtime::BehaviorId>,
        snapshot: Option<Box<grow_runtime::SessionRuntimeSnapshot>>,
    },
    HistoryPageLoaded {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        conversation_id: String,
        generation: u64,
        request_id: u64,
        query: grow_runtime::HistoryPageQuery,
        result: Result<Box<ProjectedHistoryPage>, String>,
    },
    HistoryTimelineLoaded {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        conversation_id: String,
        generation: u64,
        result: Result<Vec<grow_runtime::TimelineCatalogEntry>, String>,
    },
    ChildSeedHistoryLoaded {
        request: crate::app::subagent::ChildSeedHistoryRequest,
        result: Result<Box<crate::scrollback::state::ScrollbackState>, String>,
    },
    CompleteTranscriptBuilt {
        agent_id: AgentId,
        root_agent_id: AgentId,
        root_binding_epoch: u32,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        purpose: CompleteTranscriptPurpose,
        result: Result<CompleteTranscriptOutput, String>,
    },
    SessionLoadFailed {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        error: String,
    },
    SessionResynced {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        generation: u64,
        models: Option<SessionModelState>,
        behavior: Option<grow_runtime::BehaviorId>,
        snapshot: Option<Box<grow_runtime::SessionRuntimeSnapshot>>,
    },
    SessionTitleFromDisk {
        agent_id: AgentId,
        title: Option<(String, bool)>,
    },
    SessionListLoaded {
        sessions: Vec<crate::app::root::SessionPickerEntry>,
        scope: ListScope,
        seq: u64,
        query: Option<String>,
    },
    SessionListFailed {
        error: String,
        seq: u64,
        query: Option<String>,
    },
    ProjectPickerRecentsLoaded {
        agent_id: AgentId,
        picker_id: String,
        dirs: Vec<(std::path::PathBuf, chrono::DateTime<chrono::Utc>)>,
    },
    DashboardLocationCandidatesLoaded {
        base_cwd: std::path::PathBuf,
        picker_id: String,
        dirs: Vec<(std::path::PathBuf, chrono::DateTime<chrono::Utc>)>,
        worktrees: std::collections::HashMap<std::path::PathBuf, String>,
    },
    SessionSearchDebounceExpired {
        query: String,
        seq: u64,
    },
    RosterLoaded {
        sessions: Vec<crate::app::roster::RosterEntry>,
    },
    RosterFailed {
        error: String,
    },
    DashboardSessionsLoaded {
        sessions: Vec<crate::app::roster::RosterEntry>,
    },
    CardDetailLoaded {
        session_id: String,
        generation: u64,
        detail: crate::app::root::CardDetail,
    },
    PromptSessionMissing {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        prompt_id: String,
    },
    PromptResponse {
        agent_id: AgentId,
        result: Result<event_model::PromptResponse, String>,
        http_status: Option<u16>,
        prompt_id: Option<String>,
    },
    SwitchBehaviorComplete {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        control_token: crate::app::session::SessionControlToken,
        mode: tools::types::BehaviorId,
        result: Result<ControlRpcOutcome, ControlRequestFailure>,
    },
    CancelComplete,
    KillSubagentComplete {
        session_id: event_model::SessionId,
        subagent_id: String,
        outcome: SubagentKillOutcome,
    },
    SteerSubagentComplete {
        agent_id: AgentId,
        subagent_id: String,
        error: Option<String>,
    },
    SessionLimitsComplete {
        agent_id: AgentId,
        updated: bool,
        result: Result<std::collections::BTreeMap<String, u64>, String>,
    },
    PreferredModelPersisted {
        result: Result<(), String>,
    },
    CompactComplete {
        agent_id: AgentId,
        track_foreground: bool,
        result: Result<CompactRequestStatus, event_model::Error>,
    },
    BgTaskKilled {
        session_id: String,
        task_id: String,
        outcome: Option<tools::types::KillOutcome>,
    },
    BgTaskKillFailed {
        session_id: String,
        task_id: String,
        error: String,
    },
    SwitchModelComplete {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        control_token: super::session::SessionControlToken,
        model_id: ModelId,
        effort: Option<ReasoningEffort>,
        result: Result<ControlRpcOutcome, ControlRequestFailure>,
    },
    SwitchAgentComplete {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        control_token: super::session::SessionControlToken,
        agent_name: String,
        result: Result<ControlRpcOutcome, ControlRequestFailure>,
    },
    PromptHistoryLoaded {
        agent_id: AgentId,
        prompts: Vec<String>,
    },
    SessionAgentNameResolved {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        revision: u64,
        agent_name: Option<String>,
    },
    AgentsModalLoaded {
        agent_id: AgentId,
        load_token: u64,
        result: Result<(Vec<crate::views::agents_modal::AgentListEntry>, String), String>,
    },
    SwitchAgentCatalogLoaded {
        agent_id: AgentId,
        request_token: u64,
        binding_epoch: u32,
        session_id: Option<event_model::SessionId>,
        result: Result<Vec<crate::slash::command::AgentArg>, String>,
    },
    McpsListLoaded {
        agent_id: AgentId,
        result: Result<Vec<crate::views::mcps_modal::McpServerInfo>, String>,
    },
    McpSetupSubmitDone {
        agent_id: AgentId,
        server_name: String,
        result: Result<(), String>,
    },
    HooksListLoaded {
        agent_id: AgentId,
        result: Result<HooksListResponse, String>,
    },
    HooksActionResult {
        agent_id: AgentId,
        result: Result<ActionOutcome, String>,
    },
    SkillsListLoaded {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        result: Result<Vec<tools::implementations::skills::types::SkillInfo>, String>,
    },
    SkillsToggleDone {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        result: Result<Vec<tools::implementations::skills::types::SkillInfo>, String>,
    },
    McpToggleDone {
        agent_id: AgentId,
        result: Result<(), String>,
    },
    SessionInfoComplete {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        revision: u64,
        info: Box<SessionInfoResponse>,
        text: String,
        title: Option<String>,
        show_resolved_model: bool,
        nonce: u64,
    },
    SessionInfoFailed {
        agent_id: AgentId,
        error: String,
        nonce: u64,
    },
    SessionCloseResolved {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        binding_epoch: u32,
        result: Result<(), String>,
    },
    RenameSessionComplete {
        agent_id: AgentId,
        title: String,
    },
    RenameSessionFailed {
        agent_id: AgentId,
        error: String,
    },
    DeleteSessionComplete {
        session_id: String,
        after: AfterSessionDelete,
        bindings: Vec<(AgentId, u32)>,
    },
    DeleteSessionFailed {
        session_id: String,
        error: String,
        runtime_invalidated: Option<bool>,
        bindings: Vec<(AgentId, u32)>,
    },
    ContextInfoComplete {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        session_binding_epoch: u32,
        info: Box<SessionInfoResponse>,
        nonce: u64,
    },
    ContextInfoFailed {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        session_binding_epoch: u32,
        error: String,
        nonce: u64,
    },
    SessionUsageComplete {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        response: Box<SessionUsageResponse>,
        nonce: u64,
    },
    SessionUsageFailed {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        error: String,
        nonce: u64,
    },
    BundleStatusReady {
        has_cache: bool,
        version: Option<String>,
        agents: Vec<String>,
        skills: Vec<String>,
    },
    BundleStatusFailed {
        error: String,
    },
    CatalogEntryReady {
        kind: String,
        name: String,
        content: String,
    },
    CatalogEntryFailed {
        error: String,
    },
    BtwResponse {
        agent_id: AgentId,
        result: Result<String, String>,
        minimal_request_id: Option<uuid::Uuid>,
    },
    RecapRequested {
        session_id: event_model::SessionId,
        auto: bool,
        error: Option<String>,
    },
    RecapComplete {
        session_id: event_model::SessionId,
        auto: bool,
        away_period_id: Option<uuid::Uuid>,
        result: Result<Option<String>, String>,
    },
    InterjectQueued {
        agent_id: AgentId,
    },
    InterjectFailed {
        agent_id: AgentId,
        error: String,
        expected_turn_id: String,
        interjection_id: String,
        text: String,
        blocks: Option<Vec<event_model::ContentBlock>>,
        images: Vec<crate::prompt_images::PastedImage>,
    },
    SlashCommandExecuted {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        request: crate::slash::HostCommandRequest,
        receipt: Option<String>,
        error: Option<event_model::Error>,
    },
    TrajectoryLaunched {
        agent_id: AgentId,
        result: Result<String, String>,
    },
    TrajectoryRuntimeEnded {
        agent_id: AgentId,
        message: String,
    },
    AvailableCommandsRefreshed {
        agent_id: AgentId,
        commands: Vec<event_model::AvailableCommand>,
        tools: Option<Vec<String>>,
    },
    DeepSearchResults {
        results: Vec<SearchSessionHit>,
        seq: u64,
        error: Option<String>,
    },
    ForkSessionReady {
        agent_id: AgentId,
        new_session_id: event_model::SessionId,
        cwd: std::path::PathBuf,
    },
    ForkSessionFailed {
        agent_id: AgentId,
        error: String,
    },
    RewindPointsLoaded {
        request_id: uuid::Uuid,
        agent_id: AgentId,
        points: Vec<crate::views::rewind::RewindPointInfo>,
    },
    RewindPointsFailed {
        request_id: uuid::Uuid,
        agent_id: AgentId,
        error: String,
    },
    RewindPreviewComplete {
        request_id: uuid::Uuid,
        agent_id: AgentId,
        response: crate::views::rewind::RewindResponse,
        target_prompt_index: usize,
        mode: crate::views::rewind::RewindMode,
    },
    RewindPreviewFailed {
        request_id: uuid::Uuid,
        agent_id: AgentId,
        error: String,
    },
    RewindExecuteComplete {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        session_binding_epoch: u32,
        response: crate::views::rewind::RewindResponse,
    },
    RewindExecuteFailed {
        agent_id: AgentId,
        session_id: event_model::SessionId,
        session_binding_epoch: u32,
        error: String,
    },
    SuggestionDebounceExpired {
        agent_id: AgentId,
        generation: u64,
    },
    ShellSuggestionsLoaded {
        agent_id: AgentId,
        response: crate::views::suggestion_controller::SuggestResponseParsed,
        request_text: String,
        request_cursor: usize,
    },
    PromptSuggestionLoaded {
        agent_id: AgentId,
        suggestion: Option<String>,
        generation: u64,
    },
    SettingPersisted {
        key: crate::settings::SettingKey,
        value: crate::settings::SettingValue,
    },
    SettingPersistFailed {
        key: crate::settings::SettingKey,
        rollback_value: crate::settings::SettingValue,
        error: String,
    },
    ClipboardAttachmentProbed {
        ctx: ClipboardPasteContext,
        image: ProbedAttachment,
        file_urls: Option<String>,
    },
    PromptImagePreviewPrepared,
    ImageViewerLoaded {
        agent_id: AgentId,
        child_session_id: Option<String>,
        owner_id: u64,
        result: crate::prompt_images::ImageLoadResult,
    },
    DoctorFixPlanned {
        report_only: bool,
        target: DoctorFixTarget,
        result: Result<DoctorPlanningOutcome, String>,
    },
    DoctorFixApplied {
        target: DoctorFixTarget,
        result: Result<crate::diagnostics::FixOutcome, String>,
    },
}
