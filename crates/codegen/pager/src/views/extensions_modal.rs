//! Extensions modal popup (Hooks, Skills, MCP Servers).
//!
//! A centered overlay using the shared [`ModalWindow`](super::modal_window)
//! chrome, opened by the `/hooks`, `/skills`, and `/mcps` slash commands.
//! Blocks all input until closed with `Esc`.

use crossterm::event::{KeyCode, KeyEvent};
pub use grow_runtime::types::{
    ActionOutcome, EffectiveProvenance, HookEvent, HookHandlerType, HookInfo, HooksAction,
    HooksListResponse, McpServerInfo as RuntimeMcpServerInfo, McpServersListResponse,
    McpSessionStatus, McpToolInfo, OutcomeStatus, OverrideScopeKind, TriStateOverride,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::input::line_editor::{LineEditOutcome, LineEditor};
use crate::theme::Theme;
use crate::views::modal_window::{
    self, ModalContentArea, ModalSizing, ModalWindowConfig, ModalWindowState, Shortcut,
};
use crate::views::picker;
use tools::implementations::skills::types::SkillInfo;

/// Check if a name fuzzy-matches the search query.
/// Empty query matches everything.
fn fuzzy_matches(name: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query_lower = query.to_lowercase();
    let name_lower = name.to_lowercase();
    // Substring match first (fast path).
    if name_lower.contains(&query_lower) {
        return true;
    }
    // Fuzzy: all query chars appear in order in the name.
    let mut chars = query_lower.chars();
    let mut current = chars.next();
    for c in name_lower.chars() {
        if current == Some(c) {
            current = chars.next();
        }
    }
    current.is_none()
}

/// Check if a hook fuzzy-matches the search query across all its fields.
pub fn fuzzy_matches_hook(hook: &HookInfo, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    fuzzy_matches(&hook.name, query)
        || fuzzy_matches(&hook.event.to_string(), query)
        || hook
            .matcher
            .as_ref()
            .is_some_and(|m| fuzzy_matches(m, query))
        || hook
            .command
            .as_ref()
            .is_some_and(|c| fuzzy_matches(c, query))
        || hook.url.as_ref().is_some_and(|u| fuzzy_matches(u, query))
}

/// Word-wrap text into lines that fit within `max_w` characters.
///
/// Splits on newlines first, then wraps each paragraph at word boundaries.
/// All slicing uses `char_indices` so multi-byte UTF-8 is never split.
fn word_wrap(text: &str, max_w: usize) -> Vec<&str> {
    if max_w == 0 {
        return vec![text];
    }
    let mut result = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            result.push(line);
            continue;
        }
        let mut remaining = line;
        while !remaining.is_empty() {
            if remaining.chars().count() <= max_w {
                result.push(remaining);
                break;
            }
            let byte_limit = remaining
                .char_indices()
                .nth(max_w)
                .map(|(i, _)| i)
                .unwrap_or(remaining.len());
            let cut = remaining[..byte_limit]
                .rfind(' ')
                .filter(|&i| i > 0)
                .map(|i| i + 1)
                .unwrap_or(byte_limit);
            result.push(remaining[..cut].trim_end());
            remaining = remaining[cut..].trim_start();
        }
    }
    result
}

/// Build merged hook groups (same grouping as the renderer uses).
fn build_hook_groups<'a>(
    hooks: &'a [HookInfo],
    filter: StatusFilter,
    query: &str,
) -> Vec<(&'a str, Vec<usize>)> {
    let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
    for (i, hook) in hooks.iter().enumerate() {
        if !fuzzy_matches_hook(hook, query) {
            continue;
        }
        if !filter.matches(!hook.disabled) {
            continue;
        }
        if let Some(g) = groups.iter_mut().find(|g| g.0 == hook.source_dir) {
            g.1.push(i);
        } else {
            groups.push((&hook.source_dir, vec![i]));
        }
    }
    groups
}

/// Find the next visible hook index after `current`, skipping collapsed groups.
pub fn next_visible_hook(
    hooks: &[HookInfo],
    current: usize,
    collapsed: &std::collections::HashSet<String>,
    filter: StatusFilter,
    query: &str,
) -> Option<usize> {
    if hooks.is_empty() {
        return None;
    }
    let groups = build_hook_groups(hooks, filter, query);
    // Find which group `current` belongs to.
    let mut current_group_idx = None;
    for (gi, (_source_dir, indices)) in groups.iter().enumerate() {
        if indices.contains(&current) {
            current_group_idx = Some(gi);
            break;
        }
    }
    if let Some(gi) = current_group_idx {
        let (source_dir, indices) = &groups[gi];
        // If group is expanded, try to move within the group.
        if !collapsed.contains(*source_dir)
            && let Some(&next) = indices.iter().find(|&&i| i > current)
        {
            return Some(next);
        }
        // Move to next group's first hook.
        if gi + 1 < groups.len() {
            return groups[gi + 1].1.first().copied();
        }
    } else {
        // current not found (filtered out): find first group with any index > current.
        for (_source_dir, indices) in &groups {
            if let Some(&next) = indices.iter().find(|&&i| i > current) {
                return Some(next);
            }
        }
    }
    None
}

/// Find the previous visible hook index before `current`, skipping collapsed groups.
pub fn prev_visible_hook(
    hooks: &[HookInfo],
    current: usize,
    collapsed: &std::collections::HashSet<String>,
    filter: StatusFilter,
    query: &str,
) -> Option<usize> {
    if hooks.is_empty() {
        return None;
    }
    let groups = build_hook_groups(hooks, filter, query);
    // Find which group `current` belongs to.
    let mut current_group_idx = None;
    for (gi, (_source_dir, indices)) in groups.iter().enumerate() {
        if indices.contains(&current) {
            current_group_idx = Some(gi);
            break;
        }
    }
    if let Some(gi) = current_group_idx {
        let (source_dir, indices) = &groups[gi];
        // If group is expanded, try to move within the group.
        if !collapsed.contains(*source_dir)
            && let Some(&prev) = indices.iter().rev().find(|&&i| i < current)
        {
            return Some(prev);
        }
        // Move to previous group's representative.
        if gi > 0 {
            let (prev_dir, prev_indices) = &groups[gi - 1];
            return if collapsed.contains(*prev_dir) {
                prev_indices.first().copied()
            } else {
                prev_indices.last().copied()
            };
        }
    } else {
        // current not found: find last index < current across all groups.
        let mut best: Option<usize> = None;
        for (_source_dir, indices) in &groups {
            if let Some(&prev) = indices.iter().rev().find(|&&i| i < current) {
                best = Some(prev);
            }
        }
        return best;
    }
    None
}

// ---------------------------------------------------------------------------
// Tab enum
// ---------------------------------------------------------------------------

/// Which tab is active in the extensions modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionsTab {
    Hooks,
    Skills,
    McpServers,
}

impl ExtensionsTab {
    /// All tabs in display order.
    pub const ALL: &[Self] = &[Self::Hooks, Self::Skills, Self::McpServers];

    /// Display label for the tab bar.
    pub fn label(self) -> &'static str {
        match self {
            Self::Hooks => "Hooks",
            Self::Skills => "Skills",
            Self::McpServers => "MCP Servers",
        }
    }

    /// Next tab (wraps around).
    pub fn next(self) -> Self {
        match self {
            Self::Hooks => Self::Skills,
            Self::Skills => Self::McpServers,
            Self::McpServers => Self::Hooks,
        }
    }
    /// Previous tab (wraps around).
    pub fn prev(self) -> Self {
        match self {
            Self::Hooks => Self::McpServers,
            Self::Skills => Self::Hooks,
            Self::McpServers => Self::Skills,
        }
    }

    pub fn diagnostics_tab(self) -> diagnostics::events::ExtensionsModalTab {
        use diagnostics::events::ExtensionsModalTab;
        match self {
            Self::Hooks => ExtensionsModalTab::Hooks,
            Self::Skills => ExtensionsModalTab::Skills,
            Self::McpServers => ExtensionsModalTab::McpServers,
        }
    }
}

// ---------------------------------------------------------------------------
// Status filter
// ---------------------------------------------------------------------------

/// Filter items by enabled/disabled status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusFilter {
    #[default]
    All,
    Enabled,
    Disabled,
}

impl StatusFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Enabled => "Enabled",
            Self::Disabled => "Disabled",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Enabled,
            Self::Enabled => Self::Disabled,
            Self::Disabled => Self::All,
        }
    }

    pub fn matches(self, enabled: bool) -> bool {
        match self {
            Self::All => true,
            Self::Enabled => enabled,
            Self::Disabled => !enabled,
        }
    }
}

// ---------------------------------------------------------------------------
// Button actions
// ---------------------------------------------------------------------------

/// What a button does when activated (clicked or keyboard shortcut).
#[derive(Debug, Clone)]
pub enum ButtonAction {
    /// Execute a hooks action (no args needed).
    HooksAction(HooksAction),
    /// Remove the hook under the cursor (uses source_dir from selected hook).
    RemoveSelectedHook,
    /// Toggle enable/disable on the hook under the cursor.
    ToggleSelectedHook,
    /// Toggle enable/disable on the skill under the cursor.
    ToggleSelectedSkill,
    /// Toggle enable/disable on the MCP server under the cursor.
    ToggleSelectedMcpServer,
    /// Configure setup fields for the selected MCP server.
    SetupSelectedMcpServer,
    /// Add an MCP server (parsed from inline input).
    AddMcpServer {
        name: String,
        config: Box<config_types::McpServerConfig>,
    },
    /// Remove the selected MCP server from config.toml.
    RemoveSelectedMcpServer,
    /// Reload the skills list.
    ReloadSkills,
    /// Refresh MCP server list.
    RefreshMcpList,
    ToggleExpand,
    /// Cycle the status filter (All → Enabled → Disabled → All).
    CycleFilter,
    /// Enter input mode: show an inline form so the user can type arguments,
    /// then submit the full command on Enter.
    StartInput {
        /// Command prefix used to build the typed action on submit.
        command_prefix: String,
        /// Field specifications for the form (one per input field).
        fields: Vec<FieldSpec>,
    },
}

/// Specification for a single input field in the modal form.
#[derive(Debug, Clone)]
pub struct FieldSpec {
    /// Human-readable label shown before the input field (e.g., "Name").
    pub label: String,
    /// Whether the field must be non-empty to submit.
    pub required: bool,
    /// Placeholder text shown when the field is empty.
    pub placeholder: Option<String>,
}

/// Inline input state for commands that need one or more arguments.
#[derive(Debug, Clone)]
pub struct ModalInput {
    /// Command prefix used to build the typed action on submit.
    pub command_prefix: String,
    /// Input fields.
    fields: Vec<ModalInputField>,
    /// Index of the currently focused field.
    focused: usize,
    /// Inline error cleared by text edits, completion, or field navigation.
    pub error: Option<String>,
}

/// State for a single input field in the modal form.
#[derive(Debug, Clone)]
pub struct ModalInputField {
    /// Human-readable label shown before the input field.
    label: String,
    editor: LineEditor,
    /// Whether the field must be non-empty to submit.
    required: bool,
    /// Placeholder text shown when the field is empty.
    placeholder: Option<String>,
}

impl ModalInputField {
    fn new(spec: FieldSpec) -> Self {
        Self {
            label: spec.label,
            editor: LineEditor::default(),
            required: spec.required,
            placeholder: spec.placeholder,
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn text(&self) -> &str {
        self.editor.text()
    }

    pub fn cursor_byte(&self) -> usize {
        self.editor.cursor_byte()
    }

    pub fn required(&self) -> bool {
        self.required
    }

    pub fn placeholder(&self) -> Option<&str> {
        self.placeholder.as_deref()
    }

    pub(crate) fn set_text(&mut self, text: impl Into<String>) {
        self.editor.set_text(text);
    }

    #[cfg(test)]
    fn set_cursor_byte(&mut self, cursor_byte: usize) -> LineEditOutcome {
        self.editor.set_cursor_byte(cursor_byte)
    }

    fn insert_paste(&mut self, text: &str) -> LineEditOutcome {
        self.editor.insert_paste(text)
    }

    fn handle_key(&mut self, key: &KeyEvent) -> LineEditOutcome {
        self.editor.handle_key(key)
    }

    pub(crate) fn viewport(&self, width: usize) -> ratatui_textarea::SingleLineViewport {
        self.editor.viewport(width)
    }
}

impl ModalInput {
    /// Build from a command prefix and field specs.
    pub fn from_specs(command_prefix: String, specs: Vec<FieldSpec>) -> Self {
        debug_assert!(!specs.is_empty(), "ModalInput needs at least one field");
        let fields = specs.into_iter().map(ModalInputField::new).collect();
        Self {
            command_prefix,
            fields,
            focused: 0,
            error: None,
        }
    }

    pub fn fields(&self) -> &[ModalInputField] {
        &self.fields
    }

    pub fn field(&self, index: usize) -> Option<&ModalInputField> {
        self.fields.get(index)
    }

    #[cfg(test)]
    fn field_mut(&mut self, index: usize) -> Option<&mut ModalInputField> {
        self.fields.get_mut(index)
    }

    pub fn focused_index(&self) -> usize {
        self.focused
    }

    fn focused_field_mut(&mut self) -> Option<&mut ModalInputField> {
        self.fields.get_mut(self.focused)
    }

    /// Whether there are multiple fields to navigate between.
    pub fn is_multi_field(&self) -> bool {
        self.fields.len() > 1
    }

    /// Collect all field texts into a Vec for submission.
    pub fn field_texts(&self) -> Vec<String> {
        self.fields
            .iter()
            .map(|field| field.text().to_owned())
            .collect()
    }

    /// Process a key event on the input form. Returns what the caller
    /// should do (submit, cancel, nothing, etc.) without coupling to
    /// `AgentView` or `InputOutcome`.
    pub fn handle_key(&mut self, key: &KeyEvent) -> ModalInputOutcome {
        match key {
            KeyEvent {
                code: KeyCode::Esc, ..
            } => ModalInputOutcome::Cancel,

            KeyEvent {
                code: KeyCode::Enter,
                ..
            } => {
                let field_texts = self.field_texts();
                let empty_required: Vec<&str> = self
                    .fields
                    .iter()
                    .enumerate()
                    .filter(|(i, f)| {
                        f.required() && field_texts.get(*i).is_none_or(|t| t.trim().is_empty())
                    })
                    .map(|(_, f)| f.label())
                    .collect();
                if !empty_required.is_empty() {
                    self.error = Some(format!("Required: {}", empty_required.join(", ")));
                    return ModalInputOutcome::Changed;
                }
                ModalInputOutcome::Submit {
                    command_prefix: self.command_prefix.clone(),
                    field_texts,
                }
            }

            _ if crate::input::key::is_shift_tab(key) => {
                if !self.is_multi_field() {
                    return ModalInputOutcome::Unchanged;
                }
                self.error = None;
                self.focused = if self.focused == 0 {
                    self.fields.len() - 1
                } else {
                    self.focused - 1
                };
                ModalInputOutcome::Changed
            }
            _ if crate::input::key::KeyShortcut::key(KeyCode::Tab).matches(key) => {
                if self.is_multi_field() {
                    self.error = None;
                    self.focused = (self.focused + 1) % self.fields.len();
                    return ModalInputOutcome::Changed;
                }
                let completed = self.focused_field_mut().and_then(|field| {
                    let partial = field.text()[..field.cursor_byte()].to_owned();
                    tab_complete_path(&partial)
                });
                if let Some(completed) = completed {
                    if let Some(field) = self.focused_field_mut() {
                        field.set_text(completed);
                    }
                    self.error = None;
                    return ModalInputOutcome::Changed;
                }
                ModalInputOutcome::Unchanged
            }

            _ if crate::input::key::is_paste_key(key) => {
                let Some(clip) = crate::clipboard::system_clipboard_get() else {
                    return ModalInputOutcome::Unchanged;
                };
                let outcome = self
                    .focused_field_mut()
                    .map_or(LineEditOutcome::Unhandled, |field| {
                        field.insert_paste(&clip)
                    });
                if outcome == LineEditOutcome::TextChanged {
                    self.error = None;
                    ModalInputOutcome::Changed
                } else {
                    ModalInputOutcome::Unchanged
                }
            }

            _ => {
                let outcome = self
                    .focused_field_mut()
                    .map_or(LineEditOutcome::Unhandled, |field| field.handle_key(key));
                self.finish_line_edit(outcome)
            }
        }
    }

    fn finish_line_edit(&mut self, outcome: LineEditOutcome) -> ModalInputOutcome {
        match outcome {
            LineEditOutcome::TextChanged => {
                self.error = None;
                ModalInputOutcome::Changed
            }
            LineEditOutcome::HandledNoChange | LineEditOutcome::CursorChanged => {
                ModalInputOutcome::Changed
            }
            LineEditOutcome::Unhandled => ModalInputOutcome::Unchanged,
        }
    }

    fn insert_paste(&mut self, text: &str) -> bool {
        let outcome = self
            .focused_field_mut()
            .map_or(LineEditOutcome::Unhandled, |field| field.insert_paste(text));
        if outcome == LineEditOutcome::TextChanged {
            self.error = None;
            true
        } else {
            false
        }
    }
}

/// Result of processing a key event on the modal input form.
#[derive(Debug)]
pub enum ModalInputOutcome {
    /// Event was consumed and a redraw is needed.
    Changed,
    /// No state change, skip redraw.
    Unchanged,
    /// User pressed Esc, close the input form.
    Cancel,
    /// User pressed Enter and all required fields are filled.
    Submit {
        command_prefix: String,
        field_texts: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub struct McpSetupFormState {
    pub server_name: String,
    pub field: crate::views::mcps_modal::McpSetupField,
    pub selected: usize,
    pub error: Option<String>,
}

impl McpSetupFormState {
    pub fn new(server: &crate::views::mcps_modal::McpServerInfo) -> Option<Self> {
        let setup = server.setup.as_ref()?.clone();
        Self::from_setup(server.name.clone(), setup, server.setup_values.clone())
    }

    pub fn from_setup(
        server_name: String,
        setup: crate::views::mcps_modal::McpSetupConfig,
        values: std::collections::HashMap<String, String>,
    ) -> Option<Self> {
        if setup.fields.len() != 1 {
            return None;
        }
        let field = setup.fields.into_iter().next()?;
        if field.options.is_empty() {
            return None;
        }
        let selected = values
            .get(&field.id)
            .or(field.default.as_ref())
            .and_then(|value| {
                field
                    .options
                    .iter()
                    .position(|option| option.value == *value)
            })
            .unwrap_or(0);
        Some(Self {
            server_name,
            field,
            selected,
            error: None,
        })
    }

    pub fn selected_value(&self) -> Option<String> {
        self.field
            .options
            .get(self.selected)
            .map(|option| option.value.clone())
    }

    pub fn values(&self) -> Option<std::collections::HashMap<String, String>> {
        let mut values = std::collections::HashMap::new();
        values.insert(self.field.id.clone(), self.selected_value()?);
        Some(values)
    }

    pub fn handle_key(&mut self, key: &KeyEvent) -> McpSetupOutcome {
        match key.code {
            KeyCode::Esc => McpSetupOutcome::Cancel,
            KeyCode::Up | KeyCode::Char('k') => {
                self.error = None;
                if self.selected > 0 {
                    self.selected -= 1;
                }
                McpSetupOutcome::Changed
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.error = None;
                if self.selected + 1 < self.field.options.len() {
                    self.selected += 1;
                }
                McpSetupOutcome::Changed
            }
            KeyCode::Enter => {
                if self.selected_value().is_none() {
                    self.error = Some("Select an option".to_string());
                    McpSetupOutcome::Changed
                } else {
                    McpSetupOutcome::Submit
                }
            }
            _ => McpSetupOutcome::Unchanged,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpSetupOutcome {
    Changed,
    Unchanged,
    Cancel,
    Submit,
}

/// Concrete action to run after the user presses `y` on a confirmation overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmationAction {
    /// Replay a hooks action (e.g. remove a hook source directory).
    Hooks(HooksAction),
    /// Delete a removable (local) MCP server by name.
    DeleteMcpServer { server_name: String },
}

/// Concrete target toggled after the user chooses scope (`[s] this session` vs `[g] global`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToggleScopeAction {
    McpServer {
        server_name: String,
        enabled: bool,
    },
    McpTool {
        server_name: String,
        tool_name: String,
        enabled: bool,
    },
    Skill {
        skill_name: String,
        enabled: bool,
    },
    Hook {
        hook_name: String,
        enabled: bool,
    },
    HooksSource {
        hook_names: Vec<String>,
        disable: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalMessage {
    Error(String),
    Confirmation {
        message: String,
        action: ConfirmationAction,
        pending_entry_index: Option<usize>,
    },
    /// Lightweight inline 2-option scope chooser shown when toggling MCP servers/tools, Skills,
    /// or Hooks: `[s]` this session only (memory overlay), `[g]` global (persist to config),
    /// and optionally `[r]` reset to global when currently overridden.
    ToggleScope {
        message: String,
        action: ToggleScopeAction,
        pending_entry_index: Option<usize>,
        has_session_override: bool,
    },
}

/// A rendered button's hit area and associated action.
#[derive(Debug, Clone)]
pub struct ButtonArea {
    pub rect: Rect,
    pub action: ButtonAction,
    pub key: char,
}

/// Transient, non-covering feedback shown after an extensions action
/// completes, so the list (the surface that actually changed — a bumped
/// version, a refreshed list) stays visible until an absolute deadline.
#[derive(Debug, Clone)]
pub struct ActionResultNotice {
    /// Full result text (used verbatim for the tab-wide status line).
    pub message: String,
    /// Row to anchor a badge to; `None` renders a tab-wide status line.
    pub entry_index: Option<usize>,
    pub expires_at: std::time::Instant,
}

pub const RESULT_NOTICE_DURATION: std::time::Duration = std::time::Duration::from_millis(2_500);

/// Single source of truth for the McpServers tab action keys. Consumed by
/// the renderer (hint bar), the picker (`PickerConfig::action_keys`), and
/// `resolve_key` (must have a matching arm for every entry).
pub const MCP_SERVERS_ACTION_KEYS: &[(char, &str)] = &[
    ('r', "refresh"),
    ('a', "add"),
    ('s', "setup"),
    (' ', "toggle"),
    ('x', "remove"),
];

/// Footer label for the MCP tab Ctrl+O shortcut (not in [`MCP_SERVERS_ACTION_KEYS`]).
pub const MCP_SERVERS_OPEN_CONNECTORS_FOOTER: &str = "ctrl-o open";

/// Map an action key character to its display string for shortcut hints.
///
/// Single source of truth shared by [`render_extensions_modal`] (footer
/// shortcuts) and [`crate::views::picker::render_picker`] (hint bar).
/// Returns `""` for unmapped characters.
pub fn action_key_display(ch: char) -> &'static str {
    match ch {
        ' ' => "space",
        'a' => "a",
        'd' => "d",
        'e' => "e",
        'f' => "f",
        'i' => "i",
        'o' => "o",
        'r' => "r",
        'u' => "u",
        'x' => "x",
        _ => "",
    }
}

/// Per-tab action keys for the extensions modal (footer, picker, diagnostics).
///
/// Space stays labeled `"toggle"` on the wire for diagnostics / picker identity;
/// user-facing copy remaps via [`action_key_footer_desc`] /
/// [`action_key_cheatsheet_desc`].
pub fn extensions_action_keys(tab: ExtensionsTab) -> Vec<(char, &'static str)> {
    match tab {
        ExtensionsTab::Hooks => vec![
            ('r', "reload"),
            ('a', "add"),
            (' ', "toggle"),
            ('x', "remove"),
        ],
        ExtensionsTab::Skills => vec![(' ', "toggle"), ('f', "filter"), ('r', "reload")],
        ExtensionsTab::McpServers => MCP_SERVERS_ACTION_KEYS.to_vec(),
    }
}

/// Footer verb for an action key. Uses the state's published
/// `entry_data_indices` / `entry_group_keys` (input handling, unit tests).
pub fn action_key_footer_desc(
    ch: char,
    desc: &'static str,
    state: &ExtensionsModalState,
) -> &'static str {
    action_key_footer_desc_for_mapping(
        ch,
        desc,
        state,
        &state.entry_data_indices,
        &state.entry_group_keys,
        state.picker_state.selected,
    )
}

/// Like [`action_key_footer_desc`], but resolves the Space enable/disable verb
/// from freshly built entry-mapping slices (render path) so we need not
/// publish `state.entry_*` before paint.
fn action_key_footer_desc_for_mapping(
    ch: char,
    desc: &'static str,
    state: &ExtensionsModalState,
    entry_data_indices: &[Option<usize>],
    entry_group_keys: &[Option<String>],
    selected: usize,
) -> &'static str {
    if ch == ' ' && desc == "toggle" {
        match selected_item_enabled_at(state, entry_data_indices, entry_group_keys, selected) {
            Some(true) => "disable",
            Some(false) => "enable",
            None => "enable/disable",
        }
    } else {
        desc
    }
}

pub fn action_key_cheatsheet_desc(ch: char, desc: &'static str) -> &'static str {
    if ch == ' ' && desc == "toggle" {
        "enable/disable"
    } else {
        desc
    }
}

fn data_index_at(entry_data_indices: &[Option<usize>], selected: usize) -> Option<usize> {
    entry_data_indices.get(selected).copied().flatten()
}

/// Resolve picker selection to `(server_index, tool_index)` for an MCP tool row,
/// using the given entry-mapping slices (not necessarily yet published on `state`).
fn selected_mcp_tool_at(
    entry_data_indices: &[Option<usize>],
    entry_group_keys: &[Option<String>],
    selected: usize,
) -> Option<(usize, usize)> {
    if entry_group_keys.get(selected)?.is_some() {
        return None;
    }
    let parent_si = data_index_at(entry_data_indices, selected)?;
    let parent_pos = (0..selected).rev().find(|&i| {
        entry_group_keys
            .get(i)
            .and_then(|k| k.as_ref())
            .is_some_and(|k| k.starts_with("mcp-tools:"))
    })?;
    Some((parent_si, selected - parent_pos - 1))
}

/// Whether the selected row is enabled, using the given entry-mapping slices
/// so the render path can resolve Space enable/disable without an early
/// `state.entry_*` publish.
fn selected_item_enabled_at(
    state: &ExtensionsModalState,
    entry_data_indices: &[Option<usize>],
    entry_group_keys: &[Option<String>],
    selected: usize,
) -> Option<bool> {
    match state.active_tab {
        ExtensionsTab::Hooks => match &state.hooks_data {
            TabDataState::Loaded(data) => {
                if let Some(source_dir) = entry_group_keys
                    .get(selected)
                    .and_then(|k| k.as_deref())
                {
                    return Some(
                        data.hooks
                            .iter()
                            .filter(|h| h.source_dir == source_dir)
                            .any(|h| !h.disabled),
                    );
                }
                let idx = data_index_at(entry_data_indices, selected)?;
                let hook = data.hooks.get(idx)?;
                if state.hooks_collapsed_groups.contains(&hook.source_dir) {
                    Some(
                        data.hooks
                            .iter()
                            .filter(|h| h.source_dir == hook.source_dir)
                            .any(|h| !h.disabled),
                    )
                } else {
                    Some(!hook.disabled)
                }
            }
            _ => None,
        },
        ExtensionsTab::Skills => {
            let idx = data_index_at(entry_data_indices, selected)?;
            match &state.skills_data {
                TabDataState::Loaded(skills) => skills.get(idx).map(|s| s.enabled),
                _ => None,
            }
        }
        ExtensionsTab::McpServers => match &state.mcps_data {
            TabDataState::Loaded(servers) => {
                if let Some((si, ti)) =
                    selected_mcp_tool_at(entry_data_indices, entry_group_keys, selected)
                {
                    return servers
                        .get(si)
                        .and_then(|s| s.tools.get(ti))
                        .map(|t| t.enabled);
                }
                let idx = data_index_at(entry_data_indices, selected)?;
                servers.get(idx).map(|s| s.enabled)
            }
            _ => None,
        },
    }
}

/// Build the full list of hint items for a given extensions tab (for the
/// current section to surface all tab action keys, not just the compact
/// subset shown in the bottom bar).
pub fn tab_all_hints(tab: ExtensionsTab) -> Vec<crate::views::shortcuts_bar::HintItem> {
    use crate::input::key::KeyShortcut;
    use crate::views::shortcuts_bar::HintItem;
    use crossterm::event::{KeyCode, KeyModifiers};

    let mut hints: Vec<HintItem> = Vec::new();
    for (ch, label) in extensions_action_keys(tab) {
        let display_key = KeyShortcut::new(KeyCode::Char(ch), KeyModifiers::NONE);
        let mut item = HintItem::new(display_key, action_key_cheatsheet_desc(ch, label));
        if ch == ' ' {
            item.custom_display = Some("Space");
        }
        hints.push(item);
    }
    // Common navigation.
    hints.push(HintItem::paired(crate::key!('j'), crate::key!('k'), "nav"));
    hints.push(HintItem::new(crate::key!(Tab), "switch tab"));
    hints.push(HintItem::new(crate::key!('/'), "search"));
    hints.push(HintItem::new(crate::key!(Enter), "expand"));
    hints.push(HintItem::new(crate::key!(Esc), "close"));
    hints
}

pub fn action_diagnostics_label(tab: ExtensionsTab, ch: char) -> Option<String> {
    extensions_action_keys(tab)
        .iter()
        .find(|&&(c, _)| c == ch)
        .map(|&(_, label)| label.replace(' ', "_"))
}

/// Resolve a key press to a button action based on the active tab.
pub fn resolve_key(tab: ExtensionsTab, ch: char) -> Option<ButtonAction> {
    match (tab, ch) {
        // Hooks tab
        (ExtensionsTab::Hooks, 'r') => Some(ButtonAction::HooksAction(HooksAction::Reload)),
        (ExtensionsTab::Hooks, 'a') => Some(ButtonAction::StartInput {
            command_prefix: "hooks_add".into(),
            fields: vec![FieldSpec {
                label: "Path".into(),
                required: true,
                placeholder: None,
            }],
        }),
        // Remove acts on the selected hook — resolved at dispatch time.
        (ExtensionsTab::Hooks, 'x') => Some(ButtonAction::RemoveSelectedHook),
        // Toggle enable/disable on the selected hook.
        (ExtensionsTab::Hooks, ' ') => Some(ButtonAction::ToggleSelectedHook),
        (ExtensionsTab::Skills, ' ') => Some(ButtonAction::ToggleSelectedSkill),
        (ExtensionsTab::Skills, 'r') => Some(ButtonAction::ReloadSkills),
        (ExtensionsTab::Skills, 'f') => Some(ButtonAction::CycleFilter),
        (ExtensionsTab::McpServers, 'a') => Some(ButtonAction::StartInput {
            command_prefix: "mcp_add".into(),
            // URL is required, Name is optional (auto-derived from URL),
            // so URL goes first to match the natural typing order.
            // `build_action_from_input` reads matching indices.
            fields: vec![
                FieldSpec {
                    label: "URL / Command".into(),
                    required: true,
                    placeholder: Some("https://... or command [args...]".into()),
                },
                FieldSpec {
                    label: "Name".into(),
                    required: false,
                    placeholder: Some("Auto generated by URL".into()),
                },
            ],
        }),
        (ExtensionsTab::McpServers, 'x') => Some(ButtonAction::RemoveSelectedMcpServer),
        (ExtensionsTab::McpServers, 'r') => Some(ButtonAction::RefreshMcpList),
        (ExtensionsTab::McpServers, ' ') => Some(ButtonAction::ToggleSelectedMcpServer),
        (ExtensionsTab::McpServers, 's') => Some(ButtonAction::SetupSelectedMcpServer),
        (ExtensionsTab::Hooks, 'f') => Some(ButtonAction::CycleFilter),
        (ExtensionsTab::McpServers, 'f') => Some(ButtonAction::CycleFilter),
        _ => None,
    }
}

/// Tab-complete a partial path by listing directory entries.
///
/// Expands `~` to home directory. If the partial path is a directory,
/// lists its contents. If it's a partial filename, finds matching entries
/// in the parent directory. Returns the longest common prefix among matches,
/// or `None` if no matches or the path doesn't exist.
pub fn tab_complete_path(partial: &str) -> Option<String> {
    use std::path::Path;

    if partial.is_empty() {
        return None;
    }

    // Expand ~ to home directory.
    let expanded = if let Some(rest) = partial.strip_prefix('~') {
        let home = dirs::home_dir()?;
        if rest.is_empty() || rest == "/" {
            home.to_string_lossy().to_string() + "/"
        } else {
            home.join(rest.strip_prefix('/').unwrap_or(rest))
                .to_string_lossy()
                .to_string()
        }
    } else {
        partial.to_string()
    };

    let path = Path::new(&expanded);

    // If path is an existing directory (ends with /), list its contents.
    if path.is_dir() && expanded.ends_with('/') {
        let mut entries: Vec<String> = std::fs::read_dir(path)
            .ok()?
            .filter_map(|e| e.ok())
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let full = path.join(&name);
                if full.is_dir() {
                    format!("{expanded}{name}/")
                } else {
                    format!("{expanded}{name}")
                }
            })
            .collect();
        entries.sort();
        if entries.len() == 1 {
            return Some(entries.into_iter().next().unwrap());
        }
        if entries.len() > 1 {
            return Some(longest_common_prefix(&entries));
        }
        return None;
    }

    // Partial filename: complete in parent directory.
    let parent = path.parent()?;
    let prefix = path.file_name()?.to_string_lossy().to_string();

    if !parent.is_dir() {
        return None;
    }

    let mut matches: Vec<String> = std::fs::read_dir(parent)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with(&prefix) && !name.starts_with('.')
        })
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let full = parent.join(&name);
            let parent_str = if expanded.contains('/') {
                expanded
                    .rsplit_once('/')
                    .map(|(p, _)| format!("{p}/"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            if full.is_dir() {
                format!("{parent_str}{name}/")
            } else {
                format!("{parent_str}{name}")
            }
        })
        .collect();

    matches.sort();
    if matches.is_empty() {
        return None;
    }
    if matches.len() == 1 {
        return Some(matches.into_iter().next().unwrap());
    }
    Some(longest_common_prefix(&matches))
}

/// Find the longest common prefix among a sorted list of strings.
fn longest_common_prefix(strings: &[String]) -> String {
    if strings.is_empty() {
        return String::new();
    }
    let first = &strings[0];
    let last = &strings[strings.len() - 1];
    first
        .chars()
        .zip(last.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a)
        .collect()
}
/// Collect characters from `text` until the accumulated display width
/// reaches `max_w`. Prevents wide characters (CJK, emoji) from
/// overflowing a fixed-width column.
fn take_by_width(text: &str, max_w: usize) -> String {
    let mut w = 0;
    text.chars()
        .take_while(|c| {
            let cw = unicode_width::UnicodeWidthChar::width(*c).unwrap_or(0);
            if w + cw > max_w {
                return false;
            }
            w += cw;
            true
        })
        .collect()
}

/// Build a typed action from a multi-field form submission.
///
/// `field_texts` contains one entry per field in submission order.
/// Single-field forms pass a 1-element slice; MCP add passes
/// `[url_or_command, name]` — URL first to match the on-screen field
/// order (URL is required, Name is optional / auto-derived).
pub fn build_action_from_input(
    command_prefix: &str,
    field_texts: &[String],
) -> Option<ButtonAction> {
    let first = field_texts.first().map(|s| s.trim()).unwrap_or("");

    match command_prefix {
        "hooks_add" => Some(ButtonAction::HooksAction(HooksAction::Add {
            path: first.to_string(),
        })),
        "hooks_remove" => Some(ButtonAction::HooksAction(HooksAction::Remove {
            path: first.to_string(),
        })),
        "mcp_add" => {
            // Field order: [URL / Command, Name]. URL is required.
            let url_or_cmd = first.to_string();
            let name = field_texts
                .get(1)
                .map(|s| s.trim())
                .unwrap_or_default()
                .to_string();
            if url_or_cmd.is_empty() {
                return None;
            }
            parse_mcp_add_fields(&name, &url_or_cmd)
        }
        _ => None,
    }
}

/// Derive a server name from a URL by extracting a meaningful hostname segment.
///
/// `https://mcp.linear.app/mcp` -> `linear`
/// `https://example.com/mcp` -> `example`
fn derive_name_from_url(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("server")
        .split('.')
        .find(|seg| !seg.is_empty() && *seg != "mcp" && *seg != "www")
        .unwrap_or("server")
        .to_string()
}

/// Parse MCP add from separate name and url/command fields.
///
/// If `name` is empty, derives a name from the URL hostname.
/// The `url_or_cmd` field is split on whitespace to extract the command
/// and any trailing args for stdio transport.
fn parse_mcp_add_fields(name: &str, url_or_cmd: &str) -> Option<ButtonAction> {
    use config_types::{McpServerConfig, McpServerTransportConfig};

    let mut parts = url_or_cmd.split_whitespace();
    let command_or_url = parts.next()?;
    let rest: Vec<String> = parts.map(String::from).collect();

    let is_url = command_or_url.starts_with("http://") || command_or_url.starts_with("https://");

    let name = if name.is_empty() {
        if is_url {
            derive_name_from_url(command_or_url)
        } else {
            command_or_url.to_string()
        }
    } else {
        name.to_string()
    };

    let transport = if is_url {
        McpServerTransportConfig::StreamableHttp {
            url: command_or_url.to_string(),
            transport_type: None,
            bearer_token_env_var: None,
            headers: None,
        }
    } else {
        McpServerTransportConfig::Stdio {
            command: command_or_url.to_string(),
            args: rest,
            env: None,
            cwd: None,
        }
    };

    Some(ButtonAction::AddMcpServer {
        name,
        config: Box::new(McpServerConfig {
            transport,
            enabled: true,
            max_access: tool_protocol::ToolAccess::All,
            setup: None,
            startup_timeout_sec: None,
            tool_timeout_sec: None,
            tool_timeouts: None,
            expose_image_base64: None,
        }),
    })
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Per-tab data fetching lifecycle.
#[derive(Debug)]
pub enum TabDataState<T> {
    /// Fetch in progress (or not yet started).
    Loading,
    /// Data loaded successfully.
    Loaded(T),
    /// Fetch failed.
    Error(String),
}

/// State for the extensions modal popup.
pub struct ExtensionsModalState {
    /// Shared modal window chrome state (close button, tabs, footer
    /// shortcuts, popup area). Replaces the former `last_popup_area`,
    /// `tab_areas`, `close_button_area`, `close_hovered` fields.
    pub window: ModalWindowState,
    /// Currently active tab (source of truth).
    ///
    /// `window.active_tab` (a `usize` index) is derived from this in the
    /// render path via `ExtensionsTab::ALL.position()`. Only this field
    /// should be mutated by input handlers; the window's copy is a
    /// rendering hint synced each frame.
    pub active_tab: ExtensionsTab,
    /// Hooks list data.
    pub hooks_data: TabDataState<HooksListResponse>,
    /// Cached button hit areas from last render (for mouse click).
    pub button_areas: Vec<ButtonArea>,
    /// Active inline input (when the user is typing an argument for a command).
    /// `None` = normal button mode, `Some` = input mode.
    pub input: Option<ModalInput>,
    pub mcp_setup: Option<McpSetupFormState>,
    /// Modal message state (error, confirmation prompt, etc.).
    pub modal_message: Option<ModalMessage>,
    /// Description of an in-flight action (blocks buttons while set).
    pub pending_action: Option<String>,
    /// Picker entry index with an in-flight action (shown as inline badge).
    /// Not invalidated on entry-list changes (filter/refresh/tab-switch);
    /// out-of-range is skipped at render time, but a stale-but-in-range
    /// index can decorate the wrong row.
    pub pending_entry_index: Option<usize>,
    /// Transient result feedback shown after an action succeeds: a right-aligned
    /// badge on `entry_index`'s row, or a tab-wide footer line when `None`.
    pub result_notice: Option<ActionResultNotice>,
    /// Maps visible row offset (relative to content top) to hook index.
    /// Rebuilt every render; used for mouse click → hook selection.
    pub hooks_visible_map: Vec<Option<usize>>,
    pub hooks_selected: usize,
    pub hooks_scroll: usize,
    /// Skills tab state.
    pub skills_data: TabDataState<Vec<SkillInfo>>,
    pub skills_selected: usize,
    pub skills_scroll: usize,
    /// MCP servers tab state.
    pub mcps_data: TabDataState<Vec<crate::views::mcps_modal::McpServerInfo>>,
    /// Last selection that triggered auto-scroll. Prevents mouse scroll
    /// from being overridden by auto-scroll on every render.
    pub mcps_scroll_pinned_selection: Option<usize>,
    pub mcps_scroll: usize,
    /// Expanded MCP server tool lists (by raw catalog `si`, not picker row index).
    pub mcps_tools_expanded: std::collections::HashSet<usize>,
    /// Collapsed MCP section headers (`mcp-section:*` keys). Key in set = collapsed.
    pub mcps_collapsed_sections: std::collections::HashSet<String>,
    /// Whether plugin section collapse defaults have been applied after first load.
    pub mcps_section_collapse_initialized: bool,
    /// Maps visible row offset to skill index (for mouse click).
    pub skills_visible_map: Vec<Option<usize>>,
    pub hooks_collapsed_groups: std::collections::HashSet<String>,
    /// Ephemeral session-scoped overrides for skills (`dedup_key -> TriStateOverride`)
    /// so the Skills tab can render `[disabled · session]` / `[enabled · session]` badges.
    pub skills_session_overrides: std::collections::BTreeMap<String, TriStateOverride>,
    /// Expanded skill entries (by skill index). Skills start collapsed.
    pub skills_expanded: std::collections::HashSet<usize>,
    /// Status filter for the MCP servers tab.
    pub mcps_filter: StatusFilter,
    /// Status filter for the hooks tab.
    pub hooks_filter: StatusFilter,
    /// Status filter for the skills tab.
    pub skills_filter: StatusFilter,
    /// Unified picker state for tabs managed by `render_picker_content`.
    /// Search query and search_active live here (previously duplicated).
    pub picker_state: picker::PickerState,
    /// Maps picker entry index → original data index (for action dispatch).
    /// Rebuilt every render. `None` for headers or error entries.
    pub entry_data_indices: Vec<Option<usize>>,
    /// Cached entry labels from last render (for group header identification in input handler).
    pub entry_labels_cache: Vec<String>,
    /// Maps picker entry index → group key for collapse/expand.
    /// For hooks: the source_dir string. For MCP servers: section or tools key.
    /// `None` for non-group entries.
    pub entry_group_keys: Vec<Option<String>>,
    /// Per-entry keyboard/mouse selectability (rebuilt each render).
    pub entry_non_selectable: Vec<bool>,
    /// MCP section labels: not selectable, but clickable to fold/unfold.
    pub entry_non_selectable_clickable: Vec<bool>,
}

impl Default for ExtensionsModalState {
    fn default() -> Self {
        Self::new(ExtensionsTab::Hooks)
    }
}

impl ExtensionsModalState {
    /// Whether the visible modal currently contains time-varying pixels.
    pub fn has_live_motion(&self) -> bool {
        let loading = match self.active_tab {
            ExtensionsTab::Hooks => matches!(self.hooks_data, TabDataState::Loading),
            ExtensionsTab::Skills => matches!(self.skills_data, TabDataState::Loading),
            ExtensionsTab::McpServers => matches!(self.mcps_data, TabDataState::Loading),
        };
        loading || self.pending_action.is_some()
    }

    /// Create a new modal state with the given initial tab.
    pub fn new(tab: ExtensionsTab) -> Self {
        Self {
            window: ModalWindowState::with_tabs(ExtensionsTab::ALL.len()),
            active_tab: tab,
            hooks_data: TabDataState::Loading,
            button_areas: Vec::new(),
            input: None,
            mcp_setup: None,
            modal_message: None,
            pending_action: None,
            pending_entry_index: None,
            result_notice: None,
            hooks_visible_map: Vec::new(),
            hooks_selected: 0,
            hooks_scroll: 0,
            skills_data: TabDataState::Loading,
            skills_selected: 0,
            skills_scroll: 0,
            mcps_data: TabDataState::Loading,
            mcps_scroll_pinned_selection: None,
            mcps_scroll: 0,
            mcps_tools_expanded: std::collections::HashSet::new(),
            mcps_collapsed_sections: std::collections::HashSet::new(),
            mcps_section_collapse_initialized: false,
            skills_visible_map: Vec::new(),
            skills_session_overrides: std::collections::BTreeMap::new(),
            skills_expanded: std::collections::HashSet::new(),
            hooks_collapsed_groups: std::collections::HashSet::new(),
            mcps_filter: StatusFilter::default(),
            hooks_filter: StatusFilter::default(),
            skills_filter: StatusFilter::default(),
            // PickerState mode is vestigial — ModalWindow handles framing.
            picker_state: picker::PickerState::default(),
            entry_data_indices: Vec::new(),
            entry_labels_cache: Vec::new(),
            entry_group_keys: Vec::new(),
            entry_non_selectable: Vec::new(),
            entry_non_selectable_clickable: Vec::new(),
        }
    }

    pub fn maintain_result_notice(&mut self, now: std::time::Instant) -> bool {
        if self
            .result_notice
            .as_ref()
            .is_some_and(|notice| now >= notice.expires_at)
        {
            self.result_notice = None;
            return true;
        }
        false
    }

    pub fn result_notice_deadline(&self) -> Option<std::time::Instant> {
        self.result_notice.as_ref().map(|notice| notice.expires_at)
    }

    /// Switch to a different tab and reset the per-tab transient UI state.
    pub fn switch_tab(&mut self, tab: ExtensionsTab) {
        self.active_tab = tab;
        // Clear modal flow state from the previous tab.
        self.input = None;
        self.mcp_setup = None;
        self.modal_message = None;
        self.pending_action = None;
        self.pending_entry_index = None;
        self.result_notice = None;
        self.picker_state.selected = 0;
        self.picker_state.scroll_offset = None;
        self.picker_state.expanded.clear();
        self.mcps_tools_expanded.clear();
        self.picker_state.hovered = None;
    }

    /// Whether a group header at picker index `sel` with the given
    /// `group_key` is currently expanded (children visible).
    pub fn is_group_expanded(&self, sel: usize, group_key: &str) -> bool {
        let searching = !self.picker_state.query().is_empty();

        match self.active_tab {
            // During active search we force all hook groups open so matches
            // inside previously-collapsed groups are visible.
            ExtensionsTab::Hooks => searching || !self.hooks_collapsed_groups.contains(group_key),
            ExtensionsTab::McpServers => {
                if group_key.starts_with("mcp-section:") {
                    searching || !self.mcps_collapsed_sections.contains(group_key)
                } else if let Some(si) = parse_mcp_tools_server_index(group_key) {
                    self.mcps_tools_expanded.contains(&si)
                } else {
                    false
                }
            }
            ExtensionsTab::Skills => self.picker_state.expanded.contains(&sel),
        }
    }

    /// Apply pasted text to the focused input field or the search query.
    ///
    /// Strips `\n` and `\r`. Returns `true` if any state was modified.
    pub fn apply_paste(&mut self, text: &str) -> bool {
        if let Some(ref mut input) = self.input {
            input.insert_paste(text)
        } else if self.picker_state.search_active {
            matches!(
                self.picker_state.paste_query(text),
                crate::input::line_editor::LineEditOutcome::TextChanged
            )
        } else {
            false
        }
    }

    /// Resolve the current picker selection to the original data index.
    /// Returns `None` if the selection is on a header or out of range.
    pub fn selected_data_index(&self) -> Option<usize> {
        data_index_at(&self.entry_data_indices, self.picker_state.selected)
    }

    pub fn selected_group_key(&self) -> Option<&str> {
        self.entry_group_keys
            .get(self.picker_state.selected)
            .and_then(|k| k.as_deref())
    }

    pub fn selected_item_enabled(&self) -> Option<bool> {
        selected_item_enabled_at(
            self,
            &self.entry_data_indices,
            &self.entry_group_keys,
            self.picker_state.selected,
        )
    }

    /// Resolve the picker selection to `(server_index, tool_index)` when the
    /// cursor is on an MCP tool row. Returns `None` on server rows, error/
    /// loading entries, or out-of-range. Caller must be on the McpServers tab
    /// — the helper relies on no other tab using `"mcp-tools:"` as a group-key prefix.
    pub fn selected_mcp_tool(&self) -> Option<(usize, usize)> {
        selected_mcp_tool_at(
            &self.entry_data_indices,
            &self.entry_group_keys,
            self.picker_state.selected,
        )
    }
}

/// Parse raw server index from an `mcp-tools:{si}` group key.
pub(crate) fn parse_mcp_tools_server_index(group_key: &str) -> Option<usize> {
    group_key.strip_prefix("mcp-tools:")?.parse().ok()
}

/// Build the picker non-selectable mask (static headers).
///
/// MCP section labels (`mcp-section:*`) are keyboard-selectable so j/k can
/// land on them and Enter / l / Right toggles their collapsed state — the
/// only way to expand a section once it has been collapsed.
pub fn build_entry_non_selectable(
    entry_is_header: &[bool],
    _entry_group_keys: &[Option<String>],
) -> Vec<bool> {
    entry_is_header.to_vec()
}

/// MCP section labels are now keyboard-selectable, so no rows need the
/// "non-selectable but clickable" treatment. Kept as a function so callers
/// can continue to pass a slice to the picker without per-call allocation
/// changes; the returned mask is all `false`.
pub fn build_entry_non_selectable_clickable(entry_group_keys: &[Option<String>]) -> Vec<bool> {
    vec![false; entry_group_keys.len()]
}

/// Picker rows built for the MCP servers tab (labels + mapping only).
///
/// Used by the full extensions-modal tests and by minimal mode's below-prompt
/// MCP list (`crate::minimal::panel`), which reuses this exact ordering so the
/// shared `picker_state.selected` (driven by the unchanged input handler) lines
/// up with the rendered rows.
#[derive(Debug, Default)]
pub(crate) struct McpServersPickerRows {
    pub(crate) labels: Vec<String>,
    pub(crate) group_keys: Vec<Option<String>>,
    pub(crate) data_indices: Vec<Option<usize>>,
}

/// Build MCP picker rows (section headers, servers, optional tool children).
pub(crate) fn build_mcp_servers_picker_rows(
    servers: &[crate::views::mcps_modal::McpServerInfo],
    query: &str,
    filter: StatusFilter,
    collapsed_sections: &std::collections::HashSet<String>,
    tools_expanded: &std::collections::HashSet<usize>,
) -> McpServersPickerRows {
    use crate::views::mcps_modal::{McpSectionId, section_for, section_key, section_label};

    let searching = !query.is_empty();
    let mut sections: std::collections::BTreeMap<
        McpSectionId,
        Vec<(usize, &crate::views::mcps_modal::McpServerInfo)>,
    > = std::collections::BTreeMap::new();
    for (si, server) in servers.iter().enumerate() {
        let display_name = server.display_name.as_deref().unwrap_or(&server.name);
        if !fuzzy_matches(display_name, query) {
            continue;
        }
        if !filter.matches(server.enabled) {
            continue;
        }
        sections
            .entry(section_for(server))
            .or_default()
            .push((si, server));
    }

    let mut out = McpServersPickerRows::default();
    for (section_id, section_servers) in &sections {
        let sec_key = section_key(section_id);
        let section_collapsed =
            mcp_section_children_hidden(collapsed_sections, &sec_key, searching);
        out.labels
            .push(section_label(section_id, section_servers.len()));
        out.data_indices.push(None);
        out.group_keys.push(Some(sec_key));
        if section_collapsed {
            continue;
        }
        for &(si, server) in section_servers {
            out.labels.push(
                server
                    .display_name
                    .as_deref()
                    .unwrap_or(&server.name)
                    .to_string(),
            );
            out.data_indices.push(Some(si));
            out.group_keys.push(Some(format!("mcp-tools:{si}")));
            if tools_expanded.contains(&si) {
                for t in &server.tools {
                    out.labels
                        .push(t.display_name.clone().unwrap_or_else(|| t.name.clone()));
                    out.data_indices.push(Some(si));
                    out.group_keys.push(None);
                }
            }
        }
    }
    out
}

/// On first MCP list load, collapse each distinct plugin section by default.
pub(crate) fn init_mcps_section_collapse_on_first_load(
    collapsed_sections: &mut std::collections::HashSet<String>,
    initialized: &mut bool,
    servers: &[crate::views::mcps_modal::McpServerInfo],
) {
    if *initialized {
        return;
    }
    use crate::views::mcps_modal::{McpSectionId, section_for, section_key};
    for server in servers {
        if let McpSectionId::Plugin(ref name) = section_for(server) {
            collapsed_sections.insert(section_key(&McpSectionId::Plugin(name.clone())));
        }
    }
    *initialized = true;
}

/// Whether an MCP section's child servers are hidden (mirrors render logic).
pub(crate) fn mcp_section_children_hidden(
    collapsed_sections: &std::collections::HashSet<String>,
    section_key: &str,
    searching: bool,
) -> bool {
    !searching && collapsed_sections.contains(section_key)
}

/// Derive a display label and whether the source is a custom (removable) path.
///
/// Returns `(label, is_custom)` where `is_custom` means the source was added
/// via hooks-paths and can be removed.
pub fn derive_source_label(source_dir: &str) -> (String, bool) {
    let grow = config::grow_home();
    let source_path = std::path::Path::new(source_dir);
    // Global hooks under $GROW_HOME/hooks
    let global_hooks = grow.join("hooks");
    let global_str = global_hooks.display().to_string();
    if source_dir == global_str || source_dir.starts_with(&format!("{global_str}/")) {
        return ("Global hooks".into(), false);
    }
    // Project hooks
    if source_dir.ends_with("/.grow/hooks") || source_dir.contains("/.grow/hooks/") {
        return ("Project hooks".into(), false);
    }
    // Custom directory — removable
    let display = {
        if let Ok(rest) = source_path.strip_prefix(&grow) {
            let prefix = crate::util::display_grow_home_prefix();
            let rest_str = rest.to_string_lossy();
            let rest_trimmed = rest_str.strip_prefix('/').unwrap_or(&rest_str);
            format!("Custom: {prefix}/{rest_trimmed}")
        } else if let Some(home) = dirs::home_dir() {
            let home_str = home.display().to_string();
            source_dir
                .strip_prefix(&home_str)
                .map(|rest| format!("Custom: ~{rest}"))
                .unwrap_or_else(|| format!("Custom: {source_dir}"))
        } else {
            format!("Custom: {source_dir}")
        }
    };
    (display, true)
}

// ---------------------------------------------------------------------------
// Entry builders — convert tab data into Vec<PickerEntry> for render_picker
// ---------------------------------------------------------------------------

/// Data needed to build entries for a tab. Avoids borrow conflicts with state.
struct SkillsEntryData {
    /// (skill_index, is_name_match)
    matches: Vec<(usize, bool)>,
}

fn filter_and_sort_skills(
    skills: &[SkillInfo],
    query: &str,
    filter: StatusFilter,
) -> SkillsEntryData {
    let mut matches: Vec<(usize, bool)> = Vec::new();
    let query_lower = query.to_lowercase();
    for (si, skill) in skills.iter().enumerate() {
        if !filter.matches(skill.enabled) {
            continue;
        }
        if query.is_empty() {
            matches.push((si, true));
        } else {
            let desc_text = skill
                .short_description
                .as_deref()
                .unwrap_or(&skill.description);
            let desc_lower = desc_text.to_lowercase();
            let author_lower = skill.author.as_deref().unwrap_or("").to_lowercase();
            // Plugin skills differ in label (shown) vs name (slash id); match either.
            let name_hit = skill.label().to_lowercase().contains(&query_lower)
                || skill.name.to_lowercase().contains(&query_lower);
            let desc_hit = desc_lower.contains(&query_lower);
            let author_hit = !author_lower.is_empty() && author_lower.contains(&query_lower);
            if name_hit || author_hit {
                matches.push((si, true));
            } else if desc_hit {
                matches.push((si, false));
            }
        }
    }
    matches.sort_by_key(|&(_, is_name)| !is_name);
    SkillsEntryData { matches }
}

fn skill_source_str(skill: &SkillInfo) -> String {
    if let Some(ref cs) = skill.config_source {
        match cs {
            tools::types::config_source::ConfigSource::User { path } => {
                if crate::util::is_under_user_grow_home(path) {
                    crate::util::display_user_grow_path("skills")
                } else {
                    "user".into()
                }
            }
            tools::types::config_source::ConfigSource::Project { path } => {
                let s = path.display().to_string();
                if s.contains("/.grow/") {
                    ".grow/skills".into()
                } else {
                    "project".into()
                }
            }
            _ => format!("{:?}", skill.scope).to_lowercase(),
        }
    } else {
        format!("{:?}", skill.scope).to_lowercase()
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Render the extensions modal popup as a centered overlay.
///
/// Uses the shared [`ModalWindow`](super::modal_window) for chrome
/// (border, title, close button, tab bar, footer shortcuts) and
/// [`render_picker_content`](picker::render_picker_content) for the
/// scrollable entry list inside.
///
/// `full_area` is the total area available (everything above the shortcuts bar).
pub fn render_extensions_modal(
    buf: &mut Buffer,
    full_area: Rect,
    state: &mut ExtensionsModalState,
    _shortcuts_area: Option<Rect>,
    compact: bool,
    frame: crate::motion::FrameStamp,
) {
    let theme = Theme::current();

    // Guard: if terminal is too small, bail.
    if full_area.width < 40 || full_area.height < 12 {
        state.button_areas.clear();
        return;
    }

    // When switching into (or rendering) a tab while a search query is active,
    // force-expand all items of that tab. This ensures search filtering shows
    // every match explicitly, even inside groups that were collapsed before
    // the user switched tabs.
    if !state.picker_state.query().is_empty() {
        state.picker_state.expand_all_for_search(8192);
    }

    // Tab labels and active index.
    let labels: Vec<&str> = ExtensionsTab::ALL.iter().map(|t| t.label()).collect();
    let active_idx = ExtensionsTab::ALL
        .iter()
        .position(|t| *t == state.active_tab)
        .unwrap_or(0);
    state.window.active_tab = active_idx;
    state.window.tabs_focused = state.picker_state.tabs_focused;

    // Determine filter for current tab.
    let has_filter = matches!(
        state.active_tab,
        ExtensionsTab::Hooks | ExtensionsTab::McpServers | ExtensionsTab::Skills
    );
    let filter = match state.active_tab {
        ExtensionsTab::Hooks => state.hooks_filter,
        ExtensionsTab::McpServers => state.mcps_filter,
        ExtensionsTab::Skills => state.skills_filter,
    };

    // Determine if this tab is loading.
    let loading = match state.active_tab {
        ExtensionsTab::Hooks => matches!(state.hooks_data, TabDataState::Loading),
        ExtensionsTab::Skills => matches!(state.skills_data, TabDataState::Loading),
        ExtensionsTab::McpServers => matches!(state.mcps_data, TabDataState::Loading),
    };

    // Input mode hides the entry list (form overlay owns the content area).
    let in_input_mode = state.input.is_some() || state.mcp_setup.is_some();

    // Rebuild the entry list *before* footer action labels so Space
    // enable/disable can use this frame's mapping (passed as locals to
    // `action_key_footer_desc_for_mapping`), not last frame's filter/tab/query.
    // ── Build PickerEntry list for current tab ──
    // We build owned data here and reference it for the picker.
    let mut entry_labels: Vec<String> = Vec::new();
    let mut entry_right_labels: Vec<String> = Vec::new();
    let mut entry_desc_lines: Vec<Vec<String>> = Vec::new();
    let mut entry_summary_lines: Vec<Vec<String>> = Vec::new();
    let mut entry_fields: Vec<Vec<(String, String)>> = Vec::new();
    let mut entry_is_header: Vec<bool> = Vec::new();
    let mut entry_dimmed: Vec<bool> = Vec::new();
    let mut entry_indent: Vec<u8> = Vec::new();
    let mut entry_group_keys: Vec<Option<String>> = Vec::new();
    let mut entry_badge_text: Vec<String> = Vec::new();
    let mut entry_badge_color: Vec<Option<ratatui::style::Color>> = Vec::new();
    // Maps picker entry index → original data index (for action dispatch).
    let mut entry_data_indices: Vec<Option<usize>> = Vec::new();

    // Skip building entries when in input mode (render_input_form handles that).
    if !in_input_mode && !loading {
        match state.active_tab {
            ExtensionsTab::Skills => {
                if let TabDataState::Loaded(ref skills) = state.skills_data {
                    let filtered =
                        filter_and_sort_skills(skills, state.picker_state.query(), filter);
                    for &(si, _) in &filtered.matches {
                        let skill = &skills[si];
                        let source = skill_source_str(skill);
                        entry_labels.push(skill.label().to_string());
                        let right = match &skill.author {
                            Some(a) if !a.is_empty() => format!("({} · {})", source, a),
                            _ => format!("({})", source),
                        };
                        entry_right_labels.push(right);
                        // Short description as description_lines.
                        let desc = skill
                            .short_description
                            .as_deref()
                            .unwrap_or(&skill.description);
                        if desc.is_empty() {
                            entry_desc_lines.push(vec![]);
                        } else {
                            entry_desc_lines.push(vec![desc.to_string()]);
                        }
                        entry_summary_lines.push(vec![]);
                        // Fields for expanded view.
                        let mut fields = vec![("path".to_string(), skill.path.clone())];
                        if let Some(ref a) = skill.author
                            && !a.is_empty()
                        {
                            fields.push(("author".to_string(), a.clone()));
                        }
                        if let Some(ref tools) = skill.allowed_tools
                            && !tools.is_empty()
                        {
                            fields.push(("tools".to_string(), tools.join(", ")));
                        }
                        entry_fields.push(fields);
                        entry_is_header.push(false);
                        entry_dimmed.push(!skill.enabled);
                        entry_indent.push(0);
                        entry_data_indices.push(Some(si));
                        entry_group_keys.push(None);
                        let skill_overridden = state
                            .skills_session_overrides
                            .get(&skill.dedup_key())
                            .or_else(|| state.skills_session_overrides.get(&skill.name))
                            .is_some_and(|st| *st != TriStateOverride::Inherit);
                        if !skill.enabled {
                            if skill_overridden {
                                entry_badge_text.push("[disabled · session]".into());
                                entry_badge_color.push(Some(theme.warning));
                            } else {
                                entry_badge_text.push("[disabled]".into());
                                entry_badge_color.push(Some(theme.accent_error));
                            }
                        } else if skill_overridden {
                            entry_badge_text.push("[enabled · session]".into());
                            entry_badge_color.push(Some(theme.accent_tool));
                        } else {
                            entry_badge_text.push(String::new());
                            entry_badge_color.push(None);
                        }
                    }
                } else if let TabDataState::Error(ref msg) = state.skills_data {
                    entry_labels.push(format!("Error: {}", msg));
                    entry_right_labels.push(String::new());
                    entry_desc_lines.push(vec![]);
                    entry_summary_lines.push(vec![]);
                    entry_fields.push(vec![]);
                    entry_is_header.push(false);
                    entry_dimmed.push(false);
                    entry_indent.push(0);
                    entry_data_indices.push(None);
                    entry_group_keys.push(None);
                    entry_badge_text.push(String::new());
                    entry_badge_color.push(None);
                }
            }
            ExtensionsTab::Hooks => {
                if let TabDataState::Loaded(ref data) = state.hooks_data {
                    // Group hooks by source_dir.
                    let mut groups: std::collections::BTreeMap<String, Vec<(usize, &HookInfo)>> =
                        std::collections::BTreeMap::new();
                    for (i, hook) in data.hooks.iter().enumerate() {
                        if !fuzzy_matches_hook(hook, state.picker_state.query()) {
                            continue;
                        }
                        if !state.hooks_filter.matches(!hook.disabled) {
                            continue;
                        }
                        groups
                            .entry(hook.source_dir.clone())
                            .or_default()
                            .push((i, hook));
                    }
                    for (source_dir, hooks) in &groups {
                        let (label, _is_custom) = derive_source_label(source_dir);
                        // While searching we ignore previous collapse state so
                        // every hook inside the group can be seen and matched.
                        let searching = !state.picker_state.query().is_empty();
                        let collapsed =
                            !searching && state.hooks_collapsed_groups.contains(source_dir);
                        entry_labels.push(format!("{} ({} hooks)", label, hooks.len()));
                        entry_right_labels.push(String::new());
                        entry_desc_lines.push(vec![]);
                        entry_summary_lines.push(vec![]);
                        entry_fields.push(vec![]);
                        entry_is_header.push(false); // group header, but selectable
                        entry_dimmed.push(false); // headers
                        entry_indent.push(0);
                        entry_data_indices.push(None);
                        entry_group_keys.push(Some(source_dir.clone()));
                        entry_badge_text.push(String::new());
                        entry_badge_color.push(None);
                        if collapsed {
                            continue;
                        }
                        for &(hi, hook) in hooks {
                            let event_str = hook.event.to_string();
                            let matcher_str = hook
                                .matcher
                                .as_deref()
                                .map(|m| format!(" /{m}"))
                                .unwrap_or_default();
                            entry_labels.push(format!("on:{}{}", event_str, matcher_str));
                            let cmd = hook
                                .command
                                .as_deref()
                                .unwrap_or(hook.url.as_deref().unwrap_or("(no command)"));
                            entry_right_labels.push(String::new());
                            entry_desc_lines.push(vec![format!("\u{2192} {}", cmd)]);
                            entry_summary_lines.push(vec![]);
                            entry_fields.push(vec![]);
                            entry_is_header.push(false);
                            entry_dimmed.push(hook.disabled);
                            entry_indent.push(1);
                            entry_data_indices.push(Some(hi));
                            entry_group_keys.push(None);
                            let hook_session_ov =
                                hook.provenance == EffectiveProvenance::SessionOverride;
                            let (hook_badge, hook_color) = if hook.disabled {
                                if hook_session_ov {
                                    ("[disabled · session]".into(), Some(theme.warning))
                                } else {
                                    ("[disabled]".into(), Some(theme.accent_error))
                                }
                            } else if hook_session_ov {
                                ("[enabled · session]".into(), Some(theme.accent_tool))
                            } else {
                                (String::new(), None)
                            };
                            entry_badge_text.push(hook_badge);
                            entry_badge_color.push(hook_color);
                        }
                    }
                } else if let TabDataState::Error(ref msg) = state.hooks_data {
                    entry_labels.push(format!("Error: {}", msg));
                    entry_right_labels.push(String::new());
                    entry_desc_lines.push(vec![]);
                    entry_summary_lines.push(vec![]);
                    entry_fields.push(vec![]);
                    entry_is_header.push(false);
                    entry_dimmed.push(false);
                    entry_indent.push(0);
                    entry_data_indices.push(None);
                    entry_group_keys.push(None);
                    entry_badge_text.push(String::new());
                    entry_badge_color.push(None);
                }
            }
            ExtensionsTab::McpServers => {
                if let TabDataState::Loaded(ref servers) = state.mcps_data {
                    use crate::views::mcps_modal::{
                        McpSectionId, section_description_lines, section_for, section_key,
                        section_label,
                    };

                    init_mcps_section_collapse_on_first_load(
                        &mut state.mcps_collapsed_sections,
                        &mut state.mcps_section_collapse_initialized,
                        servers,
                    );

                    let searching = !state.picker_state.query().is_empty();
                    let mut sections: std::collections::BTreeMap<
                        McpSectionId,
                        Vec<(usize, &crate::views::mcps_modal::McpServerInfo)>,
                    > = std::collections::BTreeMap::new();
                    for (si, server) in servers.iter().enumerate() {
                        let display_name = server.display_name.as_deref().unwrap_or(&server.name);
                        if !fuzzy_matches(display_name, state.picker_state.query()) {
                            continue;
                        }
                        if !state.mcps_filter.matches(server.enabled) {
                            continue;
                        }
                        sections
                            .entry(section_for(server))
                            .or_default()
                            .push((si, server));
                    }

                    for (section_id, section_servers) in &sections {
                        let sec_key = section_key(section_id);
                        let section_collapsed = mcp_section_children_hidden(
                            &state.mcps_collapsed_sections,
                            &sec_key,
                            searching,
                        );
                        entry_labels.push(section_label(section_id, section_servers.len()));
                        entry_right_labels.push(String::new());
                        entry_desc_lines.push(section_description_lines(section_id));
                        entry_summary_lines.push(vec![]);
                        entry_fields.push(vec![]);
                        entry_is_header.push(false);
                        entry_dimmed.push(false);
                        entry_indent.push(0);
                        entry_data_indices.push(None);
                        entry_group_keys.push(Some(sec_key));
                        entry_badge_text.push(String::new());
                        entry_badge_color.push(None);
                        if section_collapsed {
                            continue;
                        }
                        for &(si, server) in section_servers {
                            entry_labels.push(
                                server
                                    .display_name
                                    .clone()
                                    .unwrap_or_else(|| server.name.clone()),
                            );
                            entry_right_labels.push(format!("({})", server.source));
                            // Summary line: tools count + enabled count.
                            if server.tools.is_empty() {
                                entry_desc_lines.push(vec![
                                    "no tools (server may not be connected)".to_string(),
                                ]);
                            } else {
                                let enabled_count =
                                    server.tools.iter().filter(|t| t.enabled).count();
                                if enabled_count == server.tools.len() {
                                    entry_desc_lines
                                        .push(vec![format!("{} tools", server.tools.len())]);
                                } else {
                                    entry_desc_lines.push(vec![format!(
                                        "{} tools ({} enabled)",
                                        server.tools.len(),
                                        enabled_count
                                    )]);
                                }
                            }
                            entry_summary_lines.push(vec![]);
                            entry_fields.push(vec![]);
                            let tools_group_key = format!("mcp-tools:{si}");
                            entry_is_header.push(false);
                            entry_dimmed.push(!server.enabled);
                            entry_indent.push(1);
                            entry_data_indices.push(Some(si));
                            entry_group_keys.push(Some(tools_group_key));
                            let server_session_ov =
                                server.provenance == EffectiveProvenance::SessionOverride;
                            let (badge_text, badge_col) = if !server.enabled {
                                if server_session_ov {
                                    ("[disabled · session]".to_string(), Some(theme.warning))
                                } else {
                                    ("[disabled]".to_string(), Some(theme.accent_error))
                                }
                            } else if server_session_ov {
                                (
                                    format!("[{} · session]", server.status.label()),
                                    Some(theme.accent_tool),
                                )
                            } else {
                                (
                                    format!("[{}]", server.status.label()),
                                    Some(server.status.theme_color(&theme)),
                                )
                            };
                            entry_badge_text.push(badge_text);
                            entry_badge_color.push(badge_col);
                            if state.mcps_tools_expanded.contains(&si) {
                                for t in &server.tools {
                                    entry_labels.push(
                                        t.display_name.clone().unwrap_or_else(|| t.name.clone()),
                                    );
                                    entry_right_labels.push(String::new());
                                    let desc = t.description.as_deref().unwrap_or("");
                                    if desc.is_empty() {
                                        entry_desc_lines.push(vec![]);
                                    } else {
                                        entry_desc_lines.push(vec![desc.to_string()]);
                                    }
                                    entry_summary_lines.push(vec![]);
                                    entry_fields.push(vec![]);
                                    entry_is_header.push(false);
                                    entry_dimmed.push(!t.enabled);
                                    entry_indent.push(2);
                                    entry_data_indices.push(Some(si));
                                    entry_group_keys.push(None);
                                    let tool_session_ov =
                                        t.provenance == EffectiveProvenance::SessionOverride;
                                    let tool_badge = if !t.enabled {
                                        if tool_session_ov {
                                            ("[disabled · session]".to_string(), Some(theme.warning))
                                        } else {
                                            ("[disabled]".to_string(), Some(theme.accent_error))
                                        }
                                    } else if tool_session_ov {
                                        ("[enabled · session]".to_string(), Some(theme.accent_tool))
                                    } else {
                                        (String::new(), None)
                                    };
                                    entry_badge_text.push(tool_badge.0);
                                    entry_badge_color.push(tool_badge.1);
                                }
                            }
                        }
                    }
                } else if let TabDataState::Error(ref msg) = state.mcps_data {
                    entry_labels.push(format!("Error: {}", msg));
                    entry_right_labels.push(String::new());
                    entry_desc_lines.push(vec![]);
                    entry_summary_lines.push(vec![]);
                    entry_fields.push(vec![]);
                    entry_is_header.push(false);
                    entry_dimmed.push(false);
                    entry_indent.push(0);
                    entry_data_indices.push(None);
                    entry_group_keys.push(None);
                    entry_badge_text.push(String::new());
                    entry_badge_color.push(None);
                }
            }
        }
    }

    // Override badge for the entry with an in-flight action.
    if let Some(pending_idx) = state.pending_entry_index
        && let Some(ref pending_text) = state.pending_action
    {
        if let Some(badge) = entry_badge_text.get_mut(pending_idx) {
            *badge = format!("[{}]", pending_text.trim_end_matches("..."));
        }
        if let Some(color) = entry_badge_color.get_mut(pending_idx) {
            *color = Some(theme.warning);
        }
    }
    // A completed action marks its row with a checkmark (auto-expiring),
    // overriding the in-flight pending badge — keeps the list visible, no
    // overlay. The full result text is shown non-covering in the footer below.
    if let Some(ref n) = state.result_notice
        && let Some(row) = n.entry_index
    {
        if let Some(badge) = entry_badge_text.get_mut(row) {
            *badge = "✓".to_string();
        }
        if let Some(color) = entry_badge_color.get_mut(row) {
            *color = Some(theme.accent_success);
        }
    }
    // Build the PickerField slices from owned data.
    let field_slices: Vec<Vec<picker::PickerField<'_>>> = entry_fields
        .iter()
        .map(|fields| {
            fields
                .iter()
                .map(|(l, v)| picker::PickerField {
                    label: l.as_str(),
                    value: v.as_str(),
                })
                .collect()
        })
        .collect();
    let desc_line_refs: Vec<Vec<&str>> = entry_desc_lines
        .iter()
        .map(|lines| lines.iter().map(|s| s.as_str()).collect())
        .collect();
    let summary_line_refs: Vec<Vec<&str>> = entry_summary_lines
        .iter()
        .map(|lines| lines.iter().map(|s| s.as_str()).collect())
        .collect();

    // Build non_selectable mask (MCP section labels are not focusable rows).
    let non_selectable = build_entry_non_selectable(&entry_is_header, &entry_group_keys);
    let non_selectable_clickable = build_entry_non_selectable_clickable(&entry_group_keys);

    // Clamp selection against this frame's entry list for footer labels.
    // Do not write it to `state` until after `render_modal_window` succeeds:
    // an early return below would otherwise leave `picker_state.selected`
    // clamped while `entry_data_indices` / `entry_group_keys` stay stale
    // (published only post-paint), desyncing `selected_data_index()` and
    // toggle dispatch until a later full frame.
    let entry_count = entry_labels.len();
    let selected = if entry_count == 0 {
        0
    } else {
        state.picker_state.selected.min(entry_count - 1)
    };

    // Build per-tab action keys for the footer shortcuts.
    // Space enable/disable uses the freshly built entry-mapping locals
    // (not `state.entry_*`, which are published once after paint below).
    let action_keys = extensions_action_keys(state.active_tab);

    // Build owned labels for dynamic action-key shortcuts so we can
    // borrow from them without leaking memory. Each entry is
    // `(original_index, label)` so the shortcut `id` stays aligned
    // with `action_keys` even when some keys have no display string.
    let action_labels: Vec<(usize, String)> = action_keys
        .iter()
        .enumerate()
        .filter_map(|(i, &(ch, desc))| {
            let key_str = action_key_display(ch);
            if key_str.is_empty() {
                None
            } else {
                let verb = action_key_footer_desc_for_mapping(
                    ch,
                    desc,
                    state,
                    &entry_data_indices,
                    &entry_group_keys,
                    selected,
                );
                Some((i, format!("{key_str} {verb}")))
            }
        })
        .collect();

    // Build Shortcut list for the modal window footer.
    // Standard nav/select/close + expandable hints + per-tab action keys.
    // Build footer shortcuts: per-tab action keys + Esc close.
    // All shortcuts are clickable so they get hover highlights and
    // dispatch actions on click.
    //
    // When a modal message overlay (error OR confirmation) is showing,
    // the standard shortcuts are suppressed and a custom hint is
    // rendered directly into the footer area below. Custom render is
    // used because the dismissal keys ("any key") are multi-word and
    // would not split correctly through the default Shortcut renderer.
    // The overlay above is shortened to leave the footer line visible.
    let modal_msg_kind = state.modal_message.as_ref().map(|m| match m {
        ModalMessage::Error(_) => ModalMsgKind::Error,
        ModalMessage::Confirmation { .. } => ModalMsgKind::Confirm,
        ModalMessage::ToggleScope {
            has_session_override,
            ..
        } => ModalMsgKind::ToggleScope {
            has_reset: *has_session_override,
        },
    });
    let mut shortcuts: Vec<Shortcut<'_>> = Vec::new();
    if modal_msg_kind.is_some() {
        // Modal message overlay (error/confirmation) is rendered with
        // its own dismissal hint in the footer below — leave the
        // standard shortcuts list empty.
    } else if state.picker_state.search_active && state.input.is_none() && state.mcp_setup.is_none()
    {
        // Search bar has focus — hide the shortcuts footer entirely so
        // it doesn't compete visually with the typing cursor and so
        // typed letters don't appear to map to advertised actions
        // (they're going into the query, not triggering shortcuts).
        // Input-mode is handled below; it owns its own footer.
    } else if state.mcp_setup.is_some() {
        shortcuts.push(Shortcut {
            label: "Enter save and authenticate",
            clickable: false,
            id: 0,
        });
        shortcuts.push(Shortcut {
            label: "↑/↓ select",
            clickable: false,
            id: 0,
        });
        shortcuts.push(Shortcut {
            label: "Esc cancel",
            clickable: false,
            id: 0,
        });
    } else if let Some(ref input) = state.input {
        // "Add"/input mode: surface the keys the input form actually
        // handles. Tab is either path completion (single-field) or
        // field navigation (multi-field).
        shortcuts.push(Shortcut {
            label: "Enter submit",
            clickable: false,
            id: 0,
        });
        shortcuts.push(Shortcut {
            label: if input.is_multi_field() {
                "Tab/Shift+Tab field"
            } else {
                "Tab complete"
            },
            clickable: false,
            id: 0,
        });
        shortcuts.push(Shortcut {
            label: "Esc cancel",
            clickable: false,
            id: 0,
        });
    } else {
        // Tab/Shift+Tab cycles tabs (handled in picker.rs). Click on
        // the hint cycles to the next tab only — sentinel id 98,
        // dispatched in `handle_extensions_modal_mouse`. The hint
        // label intentionally documents only `Tab` because click
        // cycles forward; `Shift+Tab` is still listed in the
        // cheatsheet (`?` shortcut help).
        shortcuts.push(Shortcut {
            label: "Tab tabs",
            clickable: true,
            id: 98,
        });
        for &(orig_idx, ref label) in &action_labels {
            shortcuts.push(Shortcut {
                label: label.as_str(),
                clickable: true,
                id: 100 + orig_idx,
            });
        }
        if state.active_tab == ExtensionsTab::McpServers {
            shortcuts.push(Shortcut {
                label: MCP_SERVERS_OPEN_CONNECTORS_FOOTER,
                clickable: false,
                id: 0,
            });
        }
        // `e` / Shift+e / Enter still expands and collapses (handled by
        // the picker's built-in expandable branch). The hint is omitted
        // from the footer to save space — the cheatsheet still lists it.
        // ID 99 = close action, handled in the mouse handler.
        shortcuts.push(Shortcut {
            label: "Esc close",
            clickable: true,
            id: 99,
        });
        // Surface `i search` in the footer when vim nav mode is active — but
        // only on tabs where `i` is not already an action key (Marketplace
        // `install`, MCP Servers `auth`). `handle_picker_input` resolves action
        // keys before vim search entry, so on those tabs `i` never opens search
        // and the hint would mislabel the key.
        let i_is_action_key = extensions_action_keys(state.active_tab)
            .iter()
            .any(|&(ch, _)| ch == 'i');
        if !i_is_action_key {
            modal_window::push_vim_nav_search_hint(
                &mut shortcuts,
                state.picker_state.search_active,
            );
        }
    }

    // Render modal window chrome.
    let modal_config = ModalWindowConfig {
        // Empty title — the tab bar identifies the modal contents.
        title: "",
        tabs: Some(&labels),
        shortcuts: &shortcuts,
        sizing: ModalSizing {
            width_pct: 0.65,
            max_width: 160,
            min_width: 40,
            v_margin: 3,
            h_pad: 2,
            v_pad: 2,
            footer_lines: if matches!(modal_msg_kind, Some(ModalMsgKind::ToggleScope { .. })) {
                3
            } else {
                2
            },
        }
        .with_compact(compact),
        fold_info: None,
    };
    let Some(ModalContentArea {
        content: content_area,
        footer: footer_area,
        inner_x,
        inner_width,
    }) =
        modal_window::render_modal_window(buf, full_area, &mut state.window, &modal_config, &theme)
    else {
        // Too small to paint: leave selection + entry caches unchanged
        // together (see clamp comment above).
        return;
    };

    // Commit the clamped selection now that paint will continue and
    // entry maps will be published later this frame.
    state.picker_state.selected = selected;

    // In input ("Add") mode the search bar, filter indicator, and divider
    // are hidden so the bordered input form can own the full content area.
    // The search affordances are irrelevant while the user is typing into
    // a form, and the divider would float above the form awkwardly.

    let search_width = content_area.width;
    if !in_input_mode {
        // Search bar at top of content area.
        let search_active_render = state.picker_state.search_active;
        picker::render_picker_search_bar(
            buf,
            content_area.x,
            content_area.y,
            search_width,
            &theme,
            &state.picker_state,
            search_active_render,
            true, // show_search_hint
            Some(theme.bg_base),
        );
    }

    // Filter indicator (optional, right-aligned on search row).
    if has_filter && !in_input_mode {
        let rect = picker::render_filter_indicator(
            buf,
            content_area.x,
            content_area.y,
            search_width,
            &theme,
            filter.label(),
            "f",
            filter != StatusFilter::All,
            state.picker_state.filter_hovered,
        );
        state.picker_state.filter_area = Some(rect);
    } else {
        state.picker_state.filter_area = None;
    }

    // Divider below search — spans full inner width (border to border).
    // Suppressed in input mode (no search bar above to divide from).
    let sep_y = content_area.y + 1;
    if !in_input_mode && sep_y < content_area.y + content_area.height {
        picker::render_divider(
            buf,
            inner_x,
            sep_y,
            inner_width,
            &theme,
            Some(theme.bg_base),
        );
    }

    // In input mode the form takes the full content area (no search/divider
    // chrome above). Otherwise entries start one row below the divider.
    let entries_start_y = if in_input_mode {
        content_area.y
    } else {
        sep_y + 1
    };
    // Search-bar hit area: zero-rect in input mode so a click in that
    // (now empty) row doesn't accidentally activate search underneath.
    let search_bar_rect = if in_input_mode {
        Rect::default()
    } else {
        Rect::new(content_area.x, content_area.y, content_area.width, 1)
    };

    let picker_entries: Vec<picker::PickerEntry<'_>> = entry_labels
        .iter()
        .enumerate()
        .map(|(i, label)| {
            if entry_is_header[i] {
                picker::PickerEntry::Header {
                    label: label.as_str(),
                }
            } else {
                let group_key = entry_group_keys.get(i).and_then(|k| k.as_ref());
                let is_collapsible = group_key.is_some();
                // For collapsible group headers, `expanded` reflects
                // whether the group's children are visible (not in the
                // collapsed set). For regular items, it reflects the
                // picker's per-row detail expansion.
                let is_expanded = if is_collapsible {
                    state.is_group_expanded(i, group_key.unwrap())
                } else {
                    state.picker_state.expanded.contains(&i)
                };
                picker::PickerEntry::Row(picker::PickerRow {
                    label: label.as_str(),
                    right_label: entry_right_labels[i].as_str(),
                    selected: !state.picker_state.search_active
                        && !state.picker_state.tabs_focused
                        && i == state.picker_state.selected,
                    expanded: is_expanded,
                    fields: &field_slices[i],
                    description_lines: &desc_line_refs[i],
                    summary_lines: &summary_line_refs[i],
                    dimmed: entry_dimmed.get(i).copied().unwrap_or(false),
                    indent: entry_indent.get(i).copied().unwrap_or(0),
                    badge: entry_badge_text.get(i).map(|s| s.as_str()).unwrap_or(""),
                    badge_color: entry_badge_color.get(i).copied().flatten(),
                    collapsible: is_collapsible,
                    underline_last_desc: false,
                })
            }
        })
        .collect();

    // Render entries into the area below the divider.
    let entries_area = Rect {
        x: content_area.x,
        y: entries_start_y,
        width: content_area.width,
        height: content_area
            .height
            .saturating_sub(entries_start_y.saturating_sub(content_area.y)),
    };
    // In input mode the entry list is intentionally empty (we skip the
    // entry-builder loop above). Calling the picker here would render
    // its empty-state "No matches" message, which is misleading — there
    // are no entries because we're showing a form, not because nothing
    // matched. Skip the picker render and let the input-form overlay
    // below own the entries area instead.
    let (item_rects, entry_indices) = if in_input_mode {
        // No picker render in input mode: clear any stale recorded link band.
        state.picker_state.link_band = None;
        (Vec::new(), Vec::new())
    } else {
        let content_hit = picker::render_picker_content_with_scrollbar_x(
            buf,
            entries_area,
            &theme,
            &mut state.picker_state,
            &picker_entries,
            &non_selectable,
            &non_selectable_clickable,
            Some(theme.bg_base),
            loading,
            frame,
            inner_x + inner_width - 1,
        );
        (content_hit.item_rects, content_hit.entry_indices)
    };

    // Store hit areas for mouse handling. Build a PickerHitAreas so
    // handle_picker_input (used for content-level events) works.
    let filter_rect = state.picker_state.filter_area;
    state.picker_state.hit_areas = Some(picker::PickerHitAreas {
        close_button: Rect::default(), // handled by ModalWindow
        search_bar: search_bar_rect,
        item_rects,
        entry_indices,
        tab_rects: vec![], // handled by ModalWindow
        filter_rect,
    });
    state.entry_data_indices = entry_data_indices;
    state.entry_labels_cache = entry_labels;
    state.entry_group_keys = entry_group_keys;
    state.entry_non_selectable = non_selectable;
    state.entry_non_selectable_clickable = non_selectable_clickable;

    // Render input form overlay (when in input mode).
    if let Some(ref setup) = state.mcp_setup {
        let form_y = entries_start_y;
        let form_height = entries_area.height;
        if form_height > 0 {
            let form_area = Rect::new(content_area.x, form_y, content_area.width, form_height);
            render_mcp_setup_form(buf, form_area, setup, &theme);
        }
    } else if let Some(ref input) = state.input {
        let form_y = entries_start_y;
        let form_height = entries_area.height;
        if form_height > 0 {
            let form_area = Rect::new(content_area.x, form_y, content_area.width, form_height);
            render_input_form(buf, form_area, input, &theme);
        }
    }

    // Render full-screen pending overlay when no specific entry is targeted
    // (e.g., AddSource — the new row doesn't exist yet so there's no entry
    // badge to show). Covers the picker content with a centered spinner + message.
    if state.pending_action.is_some()
        && state.pending_entry_index.is_none()
        && let Some(popup_rect) = state.window.popup_area
    {
        let label = state.pending_action.as_deref().unwrap_or("Processing...");
        let frames = crate::glyphs::braille_spinner_frames();
        let display = format!("{} {label}", crate::motion::spinner_glyph(frame, frames));
        let msg_content_y = popup_rect.y + 2;
        let popup_bottom = popup_rect.y + popup_rect.height.saturating_sub(1);
        let msg_content_height = popup_bottom.saturating_sub(msg_content_y);
        let msg_content_x = popup_rect.x + 1;
        let msg_content_width = popup_rect.width.saturating_sub(2);
        if msg_content_height > 0 {
            let msg_area = Rect::new(
                msg_content_x,
                msg_content_y,
                msg_content_width,
                msg_content_height,
            );
            // Buffer::set_string merges styles; Style::reset clears UNDERLINED/BOLD
            // left by the list underneath (e.g. Managed connectors URL).
            let clear_style = Style::reset().bg(theme.bg_base);
            let text_style = Style::reset().fg(theme.accent_tool).bg(theme.bg_base);
            for y in msg_area.y..msg_area.y + msg_area.height {
                buf.set_string(
                    msg_area.x,
                    y,
                    " ".repeat(msg_area.width as usize),
                    clear_style,
                );
            }
            let msg_y = msg_area.y + msg_area.height / 2;
            let msg_x = msg_area.x + msg_area.width.saturating_sub(display.width() as u16) / 2;
            buf.set_string(msg_x, msg_y, &display, text_style);
        }
    }

    // Render modal message overlay.
    if let Some(ref msg) = state.modal_message {
        let (text, fg) = match msg {
            ModalMessage::Error(e) => (e.as_str(), theme.accent_error),
            ModalMessage::Confirmation { message, .. }
            | ModalMessage::ToggleScope { message, .. } => (message.as_str(), theme.accent_tool),
        };
        if let Some(popup_rect) = state.window.popup_area {
            let msg_content_y = popup_rect.y + 2;
            // Stop the overlay above the footer so the dismissal hint
            // we render into the footer below stays visible. Applies to
            // both errors and confirmations.
            let popup_bottom = footer_area.y;
            let msg_content_height = popup_bottom.saturating_sub(msg_content_y);
            let msg_content_x = popup_rect.x + 1;
            let msg_content_width = popup_rect.width.saturating_sub(2);
            if msg_content_height > 0 {
                let msg_area = Rect::new(
                    msg_content_x,
                    msg_content_y,
                    msg_content_width,
                    msg_content_height,
                );
                let clear_style = Style::reset().bg(theme.bg_base);
                let text_style = Style::reset().fg(fg).bg(theme.bg_base);
                for y in msg_area.y..msg_area.y + msg_area.height {
                    buf.set_string(
                        msg_area.x,
                        y,
                        " ".repeat(msg_area.width as usize),
                        clear_style,
                    );
                }
                let pad = 2u16;
                let max_w = msg_area.width.saturating_sub(pad * 2) as usize;
                let wrapped_lines: Vec<&str> = word_wrap(text, max_w);
                let msg_height = wrapped_lines.len().min(msg_area.height as usize);
                let msg_y = msg_area.y + (msg_area.height.saturating_sub(msg_height as u16)) / 2;
                for (i, wline) in wrapped_lines.iter().enumerate().take(msg_height) {
                    buf.set_string(msg_area.x + pad, msg_y + i as u16, wline, text_style);
                }
                // Dismissal hints (for both errors and confirmations)
                // are rendered into the footer below, not inline.
            }
        }
    }

    // Render the dismissal hint(s) for any modal message into the
    // footer area we kept clear above. Custom render (not via Shortcut)
    // is needed because dismissal keys ("any key") are multi-word and
    // would not split correctly through the default renderer. Colors,
    // bold modifier, and "  |  " separator all match the standard
    // footer shortcut style.
    if let Some(kind) = modal_msg_kind {
        let segments: &[(&str, &str)] = match kind {
            ModalMsgKind::Error => &[("any key", " back")],
            ModalMsgKind::Confirm => &[("y", " confirm"), ("any other key", " cancel")],
            ModalMsgKind::ToggleScope { has_reset: false } => &[
                ("s", " this session only"),
                ("g", " global (save to config)"),
                ("Esc", " cancel"),
            ],
            ModalMsgKind::ToggleScope { has_reset: true } => &[
                ("s", " this session only"),
                ("g", " global (save to config)"),
                ("r", " reset to global"),
                ("Esc", " cancel"),
            ],
        };
        render_footer_hint_segments(buf, footer_area, segments, &theme);
    } else if let Some(ref n) = state.result_notice
        && footer_area.height > 0
    {
        // Result status line (per-row and tab-wide): a non-covering success line
        // in the footer so the list stays visible above it. Auto-expires; the
        // per-row case also gets a ✓ on its row.
        let text = n.message.lines().next().unwrap_or(n.message.as_str());
        let avail = footer_area.width.saturating_sub(2) as usize;
        let shown: String = if UnicodeWidthStr::width(text) > avail {
            // Truncate by display width (file convention) so wide chars can't
            // overflow the footer, then add an ellipsis.
            let mut s = String::new();
            let mut w = 0usize;
            for ch in text.chars() {
                let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                if w + cw > avail.saturating_sub(1) {
                    break;
                }
                w += cw;
                s.push(ch);
            }
            s.push('…');
            s
        } else {
            text.to_string()
        };
        let y = footer_area.y + footer_area.height.saturating_sub(1);
        // The shortcuts bar renders underneath this row and its keys are BOLD;
        // `set_string` only *merges* style, so `Style::default()` would leave
        // that bold on any cell the message overwrites (partial-bold bleed).
        // `Style::reset()` clears all existing modifiers first.
        let clear_style = Style::reset().bg(theme.bg_base);
        let text_style = Style::reset().fg(theme.accent_success).bg(theme.bg_base);
        buf.set_string(
            footer_area.x,
            y,
            " ".repeat(footer_area.width as usize),
            clear_style,
        );
        buf.set_string(footer_area.x + 1, y, &shown, text_style);
    }
}

fn render_mcp_setup_form(buf: &mut Buffer, area: Rect, setup: &McpSetupFormState, theme: &Theme) {
    if area.height < 6 || area.width < 20 {
        return;
    }
    let h_inset: u16 = 2;
    let x = area.x + h_inset;
    let w = area.width.saturating_sub(h_inset * 2);
    let rows = (setup.field.options.len() as u16).saturating_add(4);
    let top = area.y + area.height.saturating_sub(rows) / 2;
    let title = format!("{} — {}", setup.server_name, setup.field.label);
    buf.set_string(
        x,
        top,
        take_by_width(&title, w as usize),
        Style::default()
            .fg(theme.accent_user)
            .bg(theme.bg_base)
            .add_modifier(Modifier::BOLD),
    );
    let hint = "Save and authenticate";
    buf.set_string(
        x,
        top.saturating_add(1),
        hint,
        Style::default().fg(theme.gray).bg(theme.bg_base),
    );
    for (idx, option) in setup.field.options.iter().enumerate() {
        let y = top.saturating_add(3).saturating_add(idx as u16);
        if y >= area.y + area.height {
            break;
        }
        let selected = idx == setup.selected;
        let marker = if selected { "❯" } else { " " };
        let label = format!("{marker} {}", option.label);
        let style = if selected {
            Style::default()
                .fg(theme.text_primary)
                .bg(theme.bg_highlight)
        } else {
            Style::default().fg(theme.text_primary).bg(theme.bg_base)
        };
        buf.set_string(x, y, " ".repeat(w as usize), style);
        buf.set_string(x, y, take_by_width(&label, w as usize), style);
    }
    if let Some(ref err) = setup.error {
        let y = area.y + area.height.saturating_sub(1);
        buf.set_string(
            x,
            y,
            take_by_width(err, w as usize),
            Style::default().fg(theme.accent_error).bg(theme.bg_base),
        );
    }
}

/// Kind of modal message overlay currently showing.
#[derive(Debug, Clone, Copy)]
enum ModalMsgKind {
    Error,
    Confirm,
    ToggleScope { has_reset: bool },
}

/// Render a centered list of (key, label) hint segments into the bottom
/// row of `footer_area`, joined by `  |  ` separators. Mirrors the
/// styling used by `modal_window::render_modal_shortcuts` so custom
/// dismissal hints look the same as standard footer shortcuts.
fn render_footer_hint_segments(
    buf: &mut Buffer,
    footer_area: Rect,
    segments: &[(&str, &str)],
    theme: &Theme,
) {
    if footer_area.width == 0 || footer_area.height == 0 || segments.is_empty() {
        return;
    }
    let measure = |sep: &str| -> u16 {
        let sep_w = sep.width() as u16;
        let mut w: u16 = 0;
        for (i, (key, label)) in segments.iter().enumerate() {
            if i > 0 {
                w = w.saturating_add(sep_w);
            }
            w = w.saturating_add(key.width() as u16);
            w = w.saturating_add(label.width() as u16);
        }
        w
    };

    let (separator, total_w) = {
        let wide = measure("  |  ");
        if wide <= footer_area.width {
            ("  |  ", wide)
        } else {
            (" | ", measure(" | "))
        }
    };
    let sep_w = separator.width() as u16;

    let key_style = Style::default()
        .fg(theme.text_secondary)
        .bg(theme.bg_base)
        .add_modifier(ratatui::style::Modifier::BOLD);
    let label_style = Style::default().fg(theme.gray).bg(theme.bg_base);
    let sep_style = Style::default().fg(theme.gray_dim).bg(theme.bg_base);

    let y = footer_area.y + footer_area.height.saturating_sub(1);
    if total_w == 0 {
        return;
    }
    if total_w <= footer_area.width {
        let mut x = footer_area.x + footer_area.width.saturating_sub(total_w) / 2;
        for (i, (key, label)) in segments.iter().enumerate() {
            if i > 0 {
                buf.set_string(x, y, separator, sep_style);
                x += sep_w;
            }
            let kw = key.width() as u16;
            buf.set_string(x, y, *key, key_style);
            x += kw;
            if !label.is_empty() {
                buf.set_string(x, y, *label, label_style);
                x += label.width() as u16;
            }
        }
        return;
    }

    // Fallback for very narrow viewports: pack segments across available footer rows
    // instead of dropping the hint silently.
    let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
    let mut row_w: u16 = 0;
    for (idx, (key, label)) in segments.iter().enumerate() {
        let seg_w = (key.width() + label.width()) as u16;
        let needed = if rows.last().is_some_and(|r| r.is_empty()) {
            seg_w
        } else {
            sep_w.saturating_add(seg_w)
        };
        if !rows.last().is_some_and(|r| r.is_empty())
            && row_w.saturating_add(needed) > footer_area.width
            && rows.len() < footer_area.height as usize
        {
            rows.push(vec![idx]);
            row_w = seg_w;
        } else {
            if let Some(last) = rows.last_mut() {
                last.push(idx);
            }
            row_w = row_w.saturating_add(needed);
        }
    }
    let start_y = footer_area.y + footer_area.height.saturating_sub(rows.len() as u16);
    for (row_idx, indices) in rows.iter().enumerate() {
        let mut rw: u16 = 0;
        for (pos, &seg_idx) in indices.iter().enumerate() {
            if pos > 0 {
                rw = rw.saturating_add(sep_w);
            }
            let (k, l) = segments[seg_idx];
            rw = rw.saturating_add((k.width() + l.width()) as u16);
        }
        let mut x = footer_area.x + footer_area.width.saturating_sub(rw) / 2;
        let ry = start_y + row_idx as u16;
        let max_x = footer_area.x + footer_area.width;
        for (pos, &seg_idx) in indices.iter().enumerate() {
            if pos > 0 && x.saturating_add(sep_w) <= max_x {
                buf.set_string(x, ry, separator, sep_style);
                x += sep_w;
            }
            let (k, l) = segments[seg_idx];
            let avail = max_x.saturating_sub(x) as usize;
            if avail == 0 {
                break;
            }
            let k_clip = take_by_width(k, avail);
            buf.set_string(x, ry, &k_clip, key_style);
            x += k_clip.width() as u16;
            let avail = max_x.saturating_sub(x) as usize;
            if avail > 0 && !l.is_empty() {
                let l_clip = take_by_width(l, avail);
                buf.set_string(x, ry, &l_clip, label_style);
                x += l_clip.width() as u16;
            }
        }
    }
}

/// Render an inline input form for commands that need arguments.
///
/// Each field gets its own rounded border around the input row,
/// mirroring the prompt input chrome. Labels sit above the bordered
/// row so they remain visible.
///
/// Layout (stacked, one field shown):
/// ```text
///   Label
///   ╭──────────────────────────╮
///   │ ❯ user input             │
///   ╰──────────────────────────╯
/// ```
fn render_input_form(buf: &mut Buffer, area: Rect, input: &ModalInput, theme: &Theme) {
    if area.height < 4 || area.width < 20 {
        return;
    }

    // Per field: 1 label row + 3 rows for the bordered input
    // (top border + content + bottom border).
    let field_count = input.fields().len() as u16;
    const ROWS_PER_FIELD: u16 = 4;
    let separators = field_count.saturating_sub(1); // 1 blank row between fields
    let form_rows = field_count * ROWS_PER_FIELD + separators;
    // Reserve room for an inline error row when present (1 spacer + 1 line).
    let error_rows: u16 = if input.error.is_some() { 2 } else { 0 };
    let total_rows = form_rows + error_rows;

    // Center vertically within the available area.
    let form_top = area.y + area.height.saturating_sub(total_rows) / 2;
    // Horizontal inset so the bordered box doesn't sit flush against
    // the outer modal border.
    let h_inset: u16 = 2;
    let box_x = area.x + h_inset;
    let box_w = area.width.saturating_sub(h_inset * 2);
    if box_w < 10 {
        return;
    }
    let label_x = box_x;

    let label_style = Style::default()
        .fg(theme.accent_user)
        .bg(theme.bg_base)
        .add_modifier(Modifier::BOLD);
    let label_dim_style = Style::default()
        .fg(theme.gray_dim)
        .bg(theme.bg_base)
        .add_modifier(Modifier::BOLD);
    let text_style = Style::default().fg(theme.text_primary).bg(theme.bg_base);
    let placeholder_style = Style::default().fg(theme.gray).bg(theme.bg_base);
    let prompt_style = Style::default().fg(theme.gray).bg(theme.bg_base);
    let prompt_prefix = crate::glyphs::prompt_arrow();
    let prompt_w = prompt_prefix.width() as u16;

    let mut cur_y = form_top;
    for (fi, field) in input.fields().iter().enumerate() {
        if cur_y >= area.y + area.height {
            break;
        }

        let is_focused = fi == input.focused_index();

        // Row 1: Label (sits above the bordered input, not inside).
        let ls = if is_focused {
            label_style
        } else {
            label_dim_style
        };
        buf.set_string(label_x, cur_y, field.label(), ls);
        cur_y += 1;

        // Rows 2-4: Rounded border around the single-line input.
        // Need at least 3 rows to fit top/content/bottom borders.
        let remaining = (area.y + area.height).saturating_sub(cur_y);
        if remaining < 3 {
            break;
        }
        let box_rect = Rect::new(box_x, cur_y, box_w, 3);
        let border_color = if is_focused {
            theme.prompt_border_active
        } else {
            theme.prompt_border
        };
        let border_style = Style::default().fg(border_color).bg(theme.bg_base);
        let block = ratatui::widgets::Block::default()
            .borders(ratatui::widgets::Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(border_style)
            .style(Style::default().bg(theme.bg_base));
        let inner = block.inner(box_rect);
        ratatui::widgets::Widget::render(block, box_rect, buf);

        // Content row: prompt prefix + input text or placeholder.
        // Pad 1 cell from the left side of the bordered inner area.
        let content_x = inner.x + 1;
        let content_y = inner.y;
        // Available text width = inner width - left pad - prompt prefix - 1 right margin.
        let max_text_w = inner.width.saturating_sub(1 + prompt_w + 1).max(1) as usize;

        buf.set_string(content_x, content_y, prompt_prefix, prompt_style);
        let text_x = content_x + prompt_w;

        if field.text().is_empty() {
            // Placeholder only renders when the field is NOT focused —
            // matches the prompt widget convention so the cursor isn't
            // overlapping placeholder text on the active row.
            if !is_focused && let Some(ph) = field.placeholder() {
                let display: String = take_by_width(ph, max_text_w);
                buf.set_string(text_x, content_y, &display, placeholder_style);
            }
            if is_focused && let Some(cell) = buf.cell_mut((text_x, content_y)) {
                cell.set_style(Style::default().fg(theme.bg_base).bg(theme.text_primary));
            }
        } else {
            let viewport = field.viewport(max_text_w);
            let visible = &field.text()[viewport.visible_byte_range];
            buf.set_string(text_x, content_y, visible, text_style);

            if is_focused {
                let cx = text_x + viewport.cursor_display_column as u16;
                if cx < inner.x + inner.width
                    && let Some(cell) = buf.cell_mut((cx, content_y))
                {
                    cell.set_style(Style::default().fg(theme.bg_base).bg(theme.text_primary));
                }
            }
        }

        cur_y += 3; // top border + content + bottom border

        // Blank separator between fields (skip after last field).
        if fi + 1 < input.fields().len() {
            cur_y += 1;
        }
    }

    // Inline error message below the form (outside the field borders).
    if let Some(ref err) = input.error {
        cur_y += 1;
        if cur_y < area.y + area.height {
            let error_style = Style::default().fg(theme.accent_error).bg(theme.bg_base);
            let display = take_by_width(err, box_w.saturating_sub(2) as usize);
            buf.set_string(label_x, cur_y, &display, error_style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    #[test]
    fn derive_source_label_classifies_project_and_custom_dirs() {
        let (label, is_custom) = derive_source_label("/repo/work/.grow/hooks");
        assert_eq!(label, "Project hooks");
        assert!(!is_custom);

        let (label, is_custom) = derive_source_label("/opt/custom-hooks");
        assert_eq!(label, "Custom: /opt/custom-hooks");
        assert!(is_custom);
    }

    #[test]
    fn build_entry_non_selectable_leaves_mcp_section_headers_selectable() {
        let mask = build_entry_non_selectable(
            &[false, false, true],
            &[
                Some("mcp-section:managed".into()),
                Some("mcp-tools:0".into()),
                None,
            ],
        );
        assert!(
            !mask[0],
            "MCP section label row is keyboard-selectable so j/k can land on it \
             and Enter / l toggles its collapsed state"
        );
        assert!(!mask[1]);
        assert!(mask[2], "static header rows stay non-selectable");
    }

    #[test]
    fn build_entry_non_selectable_clickable_is_empty_for_mcp_sections() {
        let mask = build_entry_non_selectable_clickable(&[
            Some("mcp-section:managed".into()),
            Some("mcp-tools:0".into()),
            None,
        ]);
        // Sections are now keyboard-selectable, so clicks go through the
        // normal Selected → toggle_fold path; no row needs the
        // non-selectable-but-clickable treatment.
        assert_eq!(mask, vec![false, false, false]);
    }

    #[test]
    fn mcp_servers_action_keys_have_resolver_arms() {
        for &(ch, label) in MCP_SERVERS_ACTION_KEYS {
            let action = resolve_key(ExtensionsTab::McpServers, ch);
            assert!(
                action.is_some(),
                "MCP_SERVERS_ACTION_KEYS advertises ('{ch}', \"{label}\") in the hint bar \
                 but resolve_key(McpServers, '{ch}') returns None — add a match arm in \
                 resolve_key or remove the entry from the const."
            );
        }
    }

    #[test]
    fn action_keys_resolve_and_have_pinned_diagnostics_labels() {
        let expected: &[(ExtensionsTab, &[(char, &str)])] = &[
            (
                ExtensionsTab::Hooks,
                &[
                    ('r', "reload"),
                    ('a', "add"),
                    (' ', "toggle"),
                    ('x', "remove"),
                ],
            ),
            (
                ExtensionsTab::Skills,
                &[(' ', "toggle"), ('f', "filter"), ('r', "reload")],
            ),
            (
                ExtensionsTab::McpServers,
                &[
                    ('r', "refresh"),
                    ('a', "add"),
                    ('s', "setup"),
                    (' ', "toggle"),
                    ('x', "remove"),
                ],
            ),
        ];
        assert_eq!(expected.len(), ExtensionsTab::ALL.len());
        for &(tab, pairs) in expected {
            let keys = extensions_action_keys(tab);
            assert_eq!(
                keys.len(),
                pairs.len(),
                "{tab:?}: action key set changed — diagnostics `action` values are wire \
                 contract; update this pinning test deliberately"
            );
            for &(ch, label) in pairs {
                assert!(
                    resolve_key(tab, ch).is_some(),
                    "extensions_action_keys({tab:?}) advertises '{ch}' but resolve_key \
                     returns None"
                );
                assert_eq!(
                    action_diagnostics_label(tab, ch).as_deref(),
                    Some(label),
                    "diagnostics label for ({tab:?}, '{ch}') drifted — these values feed \
                     product analytics; renaming the footer hint renames the metric"
                );
            }
        }
    }

    // Fixture layout (managed section, two servers with tools):
    //   0  section header     group_key=Some("mcp-section:managed")  data=None
    //   1  server 0 header    group_key=Some("mcp-tools:0")          data=Some(0)
    //   2  tool 0 of svr 0    group_key=None                         data=Some(0)
    //   3  tool 1 of svr 0    group_key=None                         data=Some(0)
    //   4  server 1 header    group_key=Some("mcp-tools:1")          data=Some(1)
    //   5  tool 0 of svr 1    group_key=None                         data=Some(1)
    fn fixture_with_two_servers_and_tools() -> ExtensionsModalState {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        state.entry_data_indices = vec![None, Some(0), Some(0), Some(0), Some(1), Some(1)];
        state.entry_group_keys = vec![
            Some("mcp-section:managed".to_string()),
            Some("mcp-tools:0".to_string()),
            None,
            None,
            Some("mcp-tools:1".to_string()),
            None,
        ];
        state
    }

    #[test]
    fn mcp_setup_form_defaults_and_pref_value() {
        use crate::views::mcps_modal::{
            McpServerDisplayStatus, McpServerInfo, McpSetupConfig, McpSetupField, McpSetupOption,
        };

        let mut server = McpServerInfo {
            name: "acme".into(),
            display_name: None,
            status: McpServerDisplayStatus::SetupRequired,
            tool_count: 0,
            setup_required: true,
            setup: Some(McpSetupConfig {
                fields: vec![McpSetupField {
                    id: "site".into(),
                    label: "Site".into(),
                    field_type: "select".into(),
                    required: true,
                    default: Some("us1".into()),
                    options: vec![
                        McpSetupOption {
                            label: "US1".into(),
                            value: "us1".into(),
                        },
                        McpSetupOption {
                            label: "US5".into(),
                            value: "us5".into(),
                        },
                    ],
                }],
            }),
            setup_values: std::collections::HashMap::new(),
            tools: vec![],
            enabled: true,
            disk_enabled: true,
            provenance: EffectiveProvenance::Disk,
            source: "plugin: acme".into(),
            plugin_name: Some("acme".into()),
        };
        let form = McpSetupFormState::new(&server).unwrap();
        assert_eq!(form.selected_value().as_deref(), Some("us1"));
        server.setup_values.insert("site".into(), "us5".into());
        let form = McpSetupFormState::new(&server).unwrap();
        assert_eq!(form.selected_value().as_deref(), Some("us5"));
        assert_eq!(form.values().unwrap()["site"], "us5");
    }

    #[test]
    fn selected_mcp_tool_returns_none_on_server_row() {
        let mut state = fixture_with_two_servers_and_tools();
        state.picker_state.selected = 0;
        assert_eq!(state.selected_mcp_tool(), None);
        state.picker_state.selected = 1;
        assert_eq!(state.selected_mcp_tool(), None);
        state.picker_state.selected = 4;
        assert_eq!(state.selected_mcp_tool(), None);
    }

    #[test]
    fn selected_mcp_tool_returns_tool_index_on_tool_row() {
        let mut state = fixture_with_two_servers_and_tools();
        state.picker_state.selected = 2;
        assert_eq!(state.selected_mcp_tool(), Some((0, 0)));
        state.picker_state.selected = 3;
        assert_eq!(state.selected_mcp_tool(), Some((0, 1)));
        state.picker_state.selected = 5;
        assert_eq!(state.selected_mcp_tool(), Some((1, 0)));
    }

    #[test]
    fn mcp_section_managed_collapsed_hides_child_servers() {
        let mut collapsed = std::collections::HashSet::new();
        collapsed.insert("mcp-section:managed".to_string());
        assert!(mcp_section_children_hidden(
            &collapsed,
            "mcp-section:managed",
            false
        ));
    }

    #[test]
    fn mcp_section_search_forces_children_visible() {
        let mut collapsed = std::collections::HashSet::new();
        collapsed.insert("mcp-section:managed".to_string());
        assert!(!mcp_section_children_hidden(
            &collapsed,
            "mcp-section:managed",
            true
        ));
    }

    #[test]
    fn mcp_is_group_expanded_search_overrides_collapsed_section() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        state
            .mcps_collapsed_sections
            .insert("mcp-section:managed".to_string());
        state.picker_state.set_query("linear");
        assert!(state.is_group_expanded(0, "mcp-section:managed"));
    }

    #[test]
    fn mcp_tools_is_group_expanded_follows_mcps_tools_expanded() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        assert!(!state.is_group_expanded(1, "mcp-tools:0"));
        state.mcps_tools_expanded.insert(0);
        assert!(state.is_group_expanded(1, "mcp-tools:0"));
        state.mcps_tools_expanded.remove(&0);
        assert!(!state.is_group_expanded(1, "mcp-tools:0"));
    }

    fn make_mcp_server_for_rows(
        name: &str,
        tools: Vec<(&str, bool)>,
    ) -> crate::views::mcps_modal::McpServerInfo {
        use crate::views::mcps_modal::{McpServerDisplayStatus, McpToolDetail};
        let tool_details: Vec<McpToolDetail> = tools
            .into_iter()
            .map(|(n, enabled)| McpToolDetail {
                name: n.into(),
                display_name: None,
                description: None,
                enabled,
                disk_enabled: enabled,
                provenance: EffectiveProvenance::Disk,
            })
            .collect();
        let tc = tool_details.len();
        crate::views::mcps_modal::McpServerInfo {
            name: name.into(),
            display_name: None,
            status: McpServerDisplayStatus::Ready,
            tool_count: tc,
            setup_required: false,
            setup: None,
            setup_values: std::collections::HashMap::new(),
            tools: tool_details,
            enabled: true,
            disk_enabled: true,
            provenance: EffectiveProvenance::Disk,
            source: "local".into(),
            plugin_name: None,
        }
    }

    #[test]
    fn mcp_tool_rows_emitted_when_tools_expanded_by_server_index() {
        let servers = vec![
            make_mcp_server_for_rows("alpha", vec![("tool-a1", true), ("tool-a2", true)]),
            make_mcp_server_for_rows("beta", vec![("tool-b1", true)]),
        ];
        let mut tools_expanded = std::collections::HashSet::new();
        tools_expanded.insert(0);
        let rows = build_mcp_servers_picker_rows(
            &servers,
            "",
            StatusFilter::All,
            &std::collections::HashSet::new(),
            &tools_expanded,
        );
        assert!(rows.labels.contains(&"tool-a1".to_string()));
        assert!(rows.labels.contains(&"tool-a2".to_string()));
        assert!(
            !rows.labels.contains(&"tool-b1".to_string()),
            "only expanded server index 0 should show tools"
        );
        let tail_index = rows.labels.len().saturating_sub(1);
        assert_ne!(
            tools_expanded.iter().copied().next(),
            Some(tail_index),
            "expansion must not use picker tail index"
        );
    }

    #[test]
    fn mcps_plugin_sections_collapsed_on_first_load() {
        use crate::views::mcps_modal::{McpServerDisplayStatus, McpServerInfo};

        let servers = vec![
            McpServerInfo {
                name: "p1-srv".into(),
                display_name: None,
                status: McpServerDisplayStatus::Ready,
                tool_count: 0,
                setup_required: false,
                setup: None,
                setup_values: std::collections::HashMap::new(),
                tools: vec![],
                enabled: true,
                disk_enabled: true,
                provenance: EffectiveProvenance::Disk,
                source: "plugin: alpha".into(),
                plugin_name: Some("alpha".into()),
            },
            McpServerInfo {
                name: "p2-srv".into(),
                display_name: None,
                status: McpServerDisplayStatus::Ready,
                tool_count: 0,
                setup_required: false,
                setup: None,
                setup_values: std::collections::HashMap::new(),
                tools: vec![],
                enabled: true,
                disk_enabled: true,
                provenance: EffectiveProvenance::Disk,
                source: "plugin: beta".into(),
                plugin_name: Some("beta".into()),
            },
        ];
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        assert!(
            !state.mcps_collapsed_sections.contains("mcp-section:local"),
            "Local section starts expanded by default for a less noisy initial view"
        );
        init_mcps_section_collapse_on_first_load(
            &mut state.mcps_collapsed_sections,
            &mut state.mcps_section_collapse_initialized,
            &servers,
        );
        assert!(
            state
                .mcps_collapsed_sections
                .contains("mcp-section:plugin:alpha")
        );
        assert!(
            state
                .mcps_collapsed_sections
                .contains("mcp-section:plugin:beta")
        );
        assert!(state.mcps_section_collapse_initialized);
    }

    #[test]
    fn selected_mcp_tool_returns_none_on_empty_or_out_of_range() {
        let state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        assert_eq!(state.selected_mcp_tool(), None);
        let mut state = fixture_with_two_servers_and_tools();
        state.picker_state.selected = 99;
        assert_eq!(state.selected_mcp_tool(), None);
    }

    #[test]
    fn selected_mcp_tool_returns_none_on_error_or_loading_entry() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        state.entry_data_indices = vec![None];
        state.entry_group_keys = vec![None];
        state.picker_state.selected = 0;
        assert_eq!(state.selected_mcp_tool(), None);
    }

    #[test]
    fn selected_mcp_tool_returns_none_when_no_parent_server_header_above() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        state.entry_data_indices = vec![Some(0)];
        state.entry_group_keys = vec![None];
        state.picker_state.selected = 0;
        assert_eq!(state.selected_mcp_tool(), None);
    }

    // ── fuzzy_matches ────────────────────────────────────────────────

    #[test]
    fn fuzzy_matches_empty_query_matches_everything() {
        assert!(fuzzy_matches("anything", ""));
    }

    #[test]
    fn fuzzy_matches_substring() {
        assert!(fuzzy_matches("rust-check", "check"));
        assert!(fuzzy_matches("rust-check", "rust"));
        assert!(fuzzy_matches("Rust-Check", "check")); // case insensitive
    }

    #[test]
    fn fuzzy_matches_subsequence() {
        assert!(fuzzy_matches("rust-check", "rc")); // r...c
        assert!(fuzzy_matches("frontend-design", "fd")); // f...d
    }

    #[test]
    fn fuzzy_matches_rejects_non_matching() {
        assert!(!fuzzy_matches("hello", "xyz"));
        assert!(!fuzzy_matches("abc", "abdc")); // query longer than would match
    }

    // ── Skills search: substring-only, title-first ordering ─────────

    fn make_skill(name: &str, desc: &str) -> tools::implementations::skills::types::SkillInfo {
        serde_json::from_value(serde_json::json!({
            "name": name,
            "description": desc,
            "path": "test",
            "scope": "user",
            "user_invocable": false,
            "userInvocable": false,
            "disable_model_invocation": false,
            "disableModelInvocation": false,
            "has_user_specified_description": false,
            "hasUserSpecifiedDescription": false,
            "enabled": true,
        }))
        .expect("valid SkillInfo fixture")
    }

    /// Skills search uses substring (not fuzzy), so "pdf" should NOT match
    /// "product design framework" even though p, d, f appear in order.
    #[test]
    fn skills_search_is_substring_not_fuzzy() {
        let skills = [
            make_skill("pdf", "PDF manipulation"),
            make_skill("product-design-framework", "Design framework for products"),
        ];
        let query = "pdf";
        let query_lower = query.to_lowercase();
        let matches: Vec<(usize, bool)> = skills
            .iter()
            .enumerate()
            .filter_map(|(si, skill)| {
                let name_lower = skill.name.to_lowercase();
                let desc_lower = skill.description.to_lowercase();
                let name_hit = name_lower.contains(&query_lower);
                let desc_hit = desc_lower.contains(&query_lower);
                if name_hit {
                    Some((si, true))
                } else if desc_hit {
                    Some((si, false))
                } else {
                    None
                }
            })
            .collect();

        // Only "pdf" should match, not "product-design-framework".
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0], (0, true));
    }

    /// Title matches should sort before description-only matches.
    #[test]
    fn skills_search_title_matches_first() {
        let skills = [
            make_skill("some-tool", "Run lint check"), // desc match only
            make_skill("check", "Run lint check"),     // name match
            make_skill("rust-check", "Rust pre-push checks"), // name match
        ];
        let query = "check";
        let query_lower = query.to_lowercase();
        let mut matches: Vec<(usize, bool)> = skills
            .iter()
            .enumerate()
            .filter_map(|(si, skill)| {
                let name_lower = skill.name.to_lowercase();
                let desc_lower = skill.description.to_lowercase();
                let name_hit = name_lower.contains(&query_lower);
                let desc_hit = desc_lower.contains(&query_lower);
                if name_hit {
                    Some((si, true))
                } else if desc_hit {
                    Some((si, false))
                } else {
                    None
                }
            })
            .collect();
        matches.sort_by_key(|&(_, is_name)| !is_name);

        assert_eq!(matches.len(), 3);
        // Name matches first (check, rust-check), then desc-only (some-tool).
        assert!(matches[0].1, "first result should be a name match");
        assert!(matches[1].1, "second result should be a name match");
        assert!(!matches[2].1, "third result should be a desc-only match");
    }

    // ── Hooks: search forces groups expanded ─────────────────────────

    #[test]
    fn hooks_collapsed_groups_ignored_during_search() {
        let mut collapsed = std::collections::HashSet::new();
        collapsed.insert("global/hooks".to_string());

        // When query is empty, collapsed groups stay collapsed.
        let query = "";
        let is_collapsed_no_query = collapsed.contains("global/hooks") && query.is_empty();
        assert!(is_collapsed_no_query);

        // When query is non-empty, collapsed groups are forced open.
        let query = "safety";
        let is_collapsed_with_query = collapsed.contains("global/hooks") && query.is_empty();
        assert!(!is_collapsed_with_query);
    }

    // ── Skills: selection clamping after filter ──────────────────────

    #[test]
    fn skills_selection_clamped_after_filter() {
        // User had selected index 10, but after filtering only 3 match.
        let mut selected: usize = 10;
        let match_count = 3usize;

        if match_count > 0 {
            selected = selected.min(match_count - 1);
        }
        assert_eq!(selected, 2); // clamped to last valid index
    }

    #[test]
    fn skills_selection_zero_when_one_match() {
        let mut selected: usize = 5;
        let match_count = 1usize;

        if match_count > 0 {
            selected = selected.min(match_count - 1);
        }
        assert_eq!(selected, 0);
    }

    // ── StatusFilter unit tests ─────────────────────────────────────

    #[test]
    fn status_filter_next_cycles() {
        assert_eq!(StatusFilter::All.next(), StatusFilter::Enabled);
        assert_eq!(StatusFilter::Enabled.next(), StatusFilter::Disabled);
        assert_eq!(StatusFilter::Disabled.next(), StatusFilter::All);
    }

    #[test]
    fn status_filter_matches() {
        assert!(StatusFilter::All.matches(true));
        assert!(StatusFilter::All.matches(false));
        assert!(StatusFilter::Enabled.matches(true));
        assert!(!StatusFilter::Enabled.matches(false));
        assert!(!StatusFilter::Disabled.matches(true));
        assert!(StatusFilter::Disabled.matches(false));
    }

    #[test]
    fn space_footer_desc_is_contextual_enable_or_disable() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::Hooks);
        assert_eq!(
            action_key_footer_desc(' ', "toggle", &state),
            "enable/disable"
        );
        assert_eq!(action_key_cheatsheet_desc(' ', "toggle"), "enable/disable");

        state.entry_data_indices = vec![Some(0), Some(1)];
        state.picker_state.selected = 0;
        state.hooks_data = TabDataState::Loaded(HooksListResponse {
            hooks: vec![
                make_hook("on", "/src", false),
                make_hook("off", "/src", true),
            ],
            project_trusted: true,
            load_errors: vec![],
        });

        assert_eq!(state.selected_item_enabled(), Some(true));
        assert_eq!(action_key_footer_desc(' ', "toggle", &state), "disable");

        state.picker_state.selected = 1;
        assert_eq!(state.selected_item_enabled(), Some(false));
        assert_eq!(action_key_footer_desc(' ', "toggle", &state), "enable");

        assert_eq!(action_key_footer_desc('a', "add", &state), "add");
        assert_eq!(action_key_footer_desc('r', "reload", &state), "reload");
        assert_eq!(action_key_cheatsheet_desc('a', "add"), "add");
    }

    /// Regression: footer Space verb must follow the *current*
    /// entry-mapping (post filter/query/tab), not a stale one from the previous
    /// list shape. Render passes freshly built locals into
    /// `action_key_footer_desc_for_mapping` (state publish is post-paint only).
    #[test]
    fn space_footer_follows_refreshed_entry_data_indices_after_filter_shape_change() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::Hooks);
        state.hooks_data = TabDataState::Loaded(HooksListResponse {
            hooks: vec![
                make_hook("on", "/src", false),
                make_hook("off", "/src", true),
            ],
            project_trusted: true,
            load_errors: vec![],
        });

        // Unfiltered shape: both rows; selection on the enabled hook.
        let unfiltered = vec![Some(0), Some(1)];
        state.picker_state.selected = 0;
        assert_eq!(
            action_key_footer_desc_for_mapping(' ', "toggle", &state, &unfiltered, &[], 0,),
            "disable"
        );

        // Filtered to the disabled hook only — same selected *row* index 0,
        // but it now maps to data index 1. Stale [Some(0), Some(1)] would still
        // report "disable"; the refreshed mapping must report "enable".
        let filtered = vec![Some(1)];
        assert_eq!(
            selected_item_enabled_at(&state, &filtered, &[], 0),
            Some(false)
        );
        assert_eq!(
            action_key_footer_desc_for_mapping(' ', "toggle", &state, &filtered, &[], 0),
            "enable"
        );

        // Published-state path (input handling / unit tests) still works when
        // state.entry_data_indices is set explicitly.
        state.entry_data_indices = filtered;
        assert_eq!(state.selected_item_enabled(), Some(false));
        assert_eq!(action_key_footer_desc(' ', "toggle", &state), "enable");
    }

    #[test]
    fn tab_all_hints_derives_from_action_keys_with_space_enable_disable() {
        for &tab in ExtensionsTab::ALL {
            let keys = extensions_action_keys(tab);
            let hints = tab_all_hints(tab);
            for (ch, label) in keys {
                let expected = action_key_cheatsheet_desc(ch, label);
                assert!(
                    hints.iter().any(|h| h.label == expected),
                    "tab_all_hints({tab:?}) missing display label {expected:?} for key {ch:?}"
                );
            }
            assert!(
                !hints.iter().any(|h| h.label == "toggle"),
                "tab_all_hints({tab:?}) must not show raw toggle"
            );
        }
    }

    // ── Tab navigation ──────────────────────────────────────────────

    #[test]
    fn tab_next_wraps_around() {
        assert_eq!(ExtensionsTab::Hooks.next(), ExtensionsTab::Skills);
        assert_eq!(ExtensionsTab::Skills.next(), ExtensionsTab::McpServers);
        assert_eq!(ExtensionsTab::McpServers.next(), ExtensionsTab::Hooks);
    }

    #[test]
    fn tab_prev_wraps_around() {
        assert_eq!(ExtensionsTab::Hooks.prev(), ExtensionsTab::McpServers);
        assert_eq!(ExtensionsTab::McpServers.prev(), ExtensionsTab::Skills);
        assert_eq!(ExtensionsTab::Skills.prev(), ExtensionsTab::Hooks);
    }

    #[test]
    fn tab_all_contains_three_tabs() {
        assert_eq!(ExtensionsTab::ALL.len(), 3);
    }

    // ── Modal state init ────────────────────────────────────────────

    #[test]
    fn modal_state_starts_loading() {
        let state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        assert_eq!(state.active_tab, ExtensionsTab::McpServers);
        assert!(matches!(state.mcps_data, TabDataState::Loading));
        assert!(matches!(state.skills_data, TabDataState::Loading));
        assert!(state.mcps_tools_expanded.is_empty());
        assert!(
            !state.mcps_collapsed_sections.contains("mcp-section:local"),
            "Local section starts expanded by default for a less noisy initial view"
        );
        assert!(!state.mcps_section_collapse_initialized);
        assert!(state.skills_expanded.is_empty());
        assert_eq!(state.skills_selected, 0);
    }

    // ── Bracketed paste ─────────────────────────────────────────────

    fn single_field_input(prefix: &str) -> ModalInput {
        ModalInput::from_specs(
            prefix.into(),
            vec![FieldSpec {
                label: "URL".into(),
                required: true,
                placeholder: None,
            }],
        )
    }

    fn mcp_add_input() -> ModalInput {
        // Field order matches `extensions_action_keys`: URL first, Name second.
        ModalInput::from_specs(
            "mcp_add".into(),
            vec![
                FieldSpec {
                    label: "URL / Command".into(),
                    required: true,
                    placeholder: None,
                },
                FieldSpec {
                    label: "Name".into(),
                    required: false,
                    placeholder: None,
                },
            ],
        )
    }

    #[test]
    fn apply_paste_inserts_url_into_focused_field_and_strips_newline() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        state.input = Some(single_field_input("test"));
        assert!(state.apply_paste("https://mcp.linear.app/mcp\n"));
        let field = state.input.as_ref().unwrap().field(0).unwrap();
        assert_eq!(field.text(), "https://mcp.linear.app/mcp");
        assert_eq!(field.cursor_byte(), "https://mcp.linear.app/mcp".len());
    }

    #[test]
    fn apply_paste_inserts_at_cursor_position() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text("AB");
        let _ = input.field_mut(0).unwrap().set_cursor_byte(1);
        state.input = Some(input);
        assert!(state.apply_paste("XY"));
        let field = state.input.as_ref().unwrap().field(0).unwrap();
        assert_eq!(field.text(), "AXYB");
        assert_eq!(field.cursor_byte(), 3);
    }

    #[test]
    fn apply_paste_strips_crlf() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        state.input = Some(single_field_input("test"));
        state.input.as_mut().unwrap().error = Some("Required: URL".to_owned());
        assert!(state.apply_paste("foo\r\nbar"));
        assert_eq!(
            state.input.as_ref().unwrap().field(0).unwrap().text(),
            "foobar"
        );
        assert!(state.input.as_ref().unwrap().error.is_none());
    }

    #[test]
    fn apply_paste_empty_is_noop() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        state.input = Some(single_field_input("test"));
        assert!(!state.apply_paste("\n\r"));
        let field = state.input.as_ref().unwrap().field(0).unwrap();
        assert_eq!(field.text(), "");
        assert_eq!(field.cursor_byte(), 0);
    }

    #[test]
    fn apply_paste_routes_to_search_when_no_input() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::Hooks);
        state.picker_state.search_active = true;
        assert!(state.apply_paste("query"));
        assert_eq!(state.picker_state.query(), "query");
    }

    #[test]
    fn apply_paste_ignored_when_idle() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::Hooks);
        assert!(!state.apply_paste("hello"));
        assert_eq!(state.picker_state.query(), "");
        assert!(state.input.is_none());
    }

    #[test]
    fn apply_paste_prefers_input_over_search() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        state.input = Some(single_field_input("test"));
        state.picker_state.search_active = true;
        assert!(state.apply_paste("url"));
        assert_eq!(
            state.input.as_ref().unwrap().field(0).unwrap().text(),
            "url"
        );
        assert_eq!(state.picker_state.query(), "");
    }

    #[test]
    fn apply_paste_targets_focused_field_in_multi_field() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
        let mut input = mcp_add_input();
        let _ = input.handle_key(&key_event(KeyCode::Tab, KeyModifiers::NONE));
        state.input = Some(input);
        assert!(state.apply_paste("my-server"));
        let input = state.input.as_ref().unwrap();
        assert_eq!(input.field(0).unwrap().text(), "");
        assert_eq!(input.field(1).unwrap().text(), "my-server");
    }

    #[test]
    fn multi_field_form_field_texts() {
        let mut input = mcp_add_input();
        input.field_mut(0).unwrap().set_text("https://example.com");
        input.field_mut(1).unwrap().set_text("my-server");
        let texts = input.field_texts();
        assert_eq!(texts, vec!["https://example.com", "my-server"]);
    }

    #[test]
    fn from_specs_creates_empty_fields() {
        let input = mcp_add_input();
        assert_eq!(input.fields().len(), 2);
        assert!(input.field(0).unwrap().text().is_empty());
        assert!(input.field(1).unwrap().text().is_empty());
        assert!(input.field(0).unwrap().required());
        assert!(!input.field(1).unwrap().required());
        assert_eq!(input.focused_index(), 0);
    }

    // ── build_action_from_input / parse_mcp_add_fields ──────────────

    // Field order in submission: [URL / Command, Name]. URL is required.

    #[test]
    fn mcp_add_url_derives_name() {
        let texts = vec!["https://mcp.linear.app/mcp".into(), "".into()];
        let action = build_action_from_input("mcp_add", &texts);
        match action {
            Some(ButtonAction::AddMcpServer { name, config }) => {
                assert_eq!(name, "linear");
                assert!(matches!(
                    config.transport,
                    config_types::McpServerTransportConfig::StreamableHttp { .. }
                ));
            }
            other => panic!("expected AddMcpServer, got {other:?}"),
        }
    }

    #[test]
    fn mcp_add_explicit_name_and_url() {
        let texts = vec!["https://example.com".into(), "my-server".into()];
        let action = build_action_from_input("mcp_add", &texts);
        match action {
            Some(ButtonAction::AddMcpServer { name, .. }) => {
                assert_eq!(name, "my-server");
            }
            other => panic!("expected AddMcpServer, got {other:?}"),
        }
    }

    #[test]
    fn mcp_add_command_with_args() {
        let texts = vec!["npx -y @some/mcp".into(), "srv".into()];
        let action = build_action_from_input("mcp_add", &texts);
        match action {
            Some(ButtonAction::AddMcpServer { name, config }) => {
                assert_eq!(name, "srv");
                match config.transport {
                    config_types::McpServerTransportConfig::Stdio { command, args, .. } => {
                        assert_eq!(command, "npx");
                        assert_eq!(args, vec!["-y", "@some/mcp"]);
                    }
                    other => panic!("expected Stdio, got {other:?}"),
                }
            }
            other => panic!("expected AddMcpServer, got {other:?}"),
        }
    }

    #[test]
    fn mcp_add_empty_url_returns_none() {
        let texts = vec!["".into(), "name".into()];
        assert!(build_action_from_input("mcp_add", &texts).is_none());
    }

    #[test]
    fn build_action_single_field_hooks() {
        let texts = vec!["/path/to/hooks".into()];
        let action = build_action_from_input("hooks_add", &texts);
        assert!(matches!(
            action,
            Some(ButtonAction::HooksAction(HooksAction::Add { .. }))
        ));
    }

    #[test]
    fn build_action_unknown_prefix_returns_none() {
        let texts = vec!["foo".into()];
        assert!(build_action_from_input("unknown", &texts).is_none());
    }

    // ── Key dispatch (ModalInput::handle_key) ───────────────────────

    fn key_event(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn handle_key_esc_cancels() {
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text("some text");
        assert!(matches!(
            input.handle_key(&key_event(KeyCode::Esc, KeyModifiers::NONE)),
            ModalInputOutcome::Cancel
        ));
    }

    #[test]
    fn handle_key_char_inserts() {
        let mut input = single_field_input("test");
        input.handle_key(&key_event(KeyCode::Char('a'), KeyModifiers::NONE));
        assert_eq!(input.field(0).unwrap().text(), "a");
        assert_eq!(input.field(0).unwrap().cursor_byte(), 1);
    }

    #[test]
    fn handle_key_ctrl_char_does_not_insert() {
        let mut input = single_field_input("test");
        let result = input.handle_key(&key_event(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert!(matches!(result, ModalInputOutcome::Unchanged));
        assert!(input.field(0).unwrap().text().is_empty());
    }

    #[test]
    fn handle_key_backspace_deletes() {
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text("ab");
        input.handle_key(&key_event(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(input.field(0).unwrap().text(), "a");
        assert_eq!(input.field(0).unwrap().cursor_byte(), 1);
    }

    #[test]
    fn handle_key_delete_forward() {
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text("ab");
        let _ = input.field_mut(0).unwrap().set_cursor_byte(0);
        input.handle_key(&key_event(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(input.field(0).unwrap().text(), "b");
        assert_eq!(input.field(0).unwrap().cursor_byte(), 0);
    }

    #[test]
    fn handle_key_ctrl_u_kills_to_start() {
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text("hello world");
        let _ = input.field_mut(0).unwrap().set_cursor_byte(5);
        input.handle_key(&key_event(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(input.field(0).unwrap().text(), " world");
        assert_eq!(input.field(0).unwrap().cursor_byte(), 0);
    }

    #[test]
    fn handle_key_ctrl_k_kills_to_end() {
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text("hello world");
        let _ = input.field_mut(0).unwrap().set_cursor_byte(5);
        input.handle_key(&key_event(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(input.field(0).unwrap().text(), "hello");
        assert_eq!(input.field(0).unwrap().cursor_byte(), 5);
    }

    #[test]
    fn handle_key_tab_navigates_multi_field() {
        let mut input = mcp_add_input();
        assert_eq!(input.focused_index(), 0);
        input.handle_key(&key_event(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(input.focused_index(), 1);
        input.handle_key(&key_event(KeyCode::Tab, KeyModifiers::SHIFT));
        assert_eq!(input.focused_index(), 0);
        input.handle_key(&key_event(KeyCode::BackTab, KeyModifiers::NONE));
        assert_eq!(input.focused_index(), 1);
    }

    #[test]
    fn modified_tab_chords_do_not_navigate_multi_field() {
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::SUPER,
        ] {
            let mut input = mcp_add_input();
            let outcome = input.handle_key(&key_event(KeyCode::Tab, modifiers));
            assert!(matches!(outcome, ModalInputOutcome::Unchanged));
            assert_eq!(input.focused_index(), 0);
        }
    }

    #[test]
    fn handle_key_submit_validates_required() {
        let mut input = mcp_add_input();
        let result = input.handle_key(&key_event(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(result, ModalInputOutcome::Changed));
        assert!(input.error.is_some());
        assert!(input.error.as_ref().unwrap().contains("URL / Command"));
    }

    #[test]
    fn handle_key_submit_succeeds() {
        let mut input = mcp_add_input();
        input.field_mut(0).unwrap().set_text("https://example.com");
        let result = input.handle_key(&key_event(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(result, ModalInputOutcome::Submit { .. }));
    }

    #[test]
    fn handle_key_home_end() {
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text("hello");
        let _ = input.field_mut(0).unwrap().set_cursor_byte(3);
        input.handle_key(&key_event(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(input.field(0).unwrap().cursor_byte(), 0);
        input.handle_key(&key_event(KeyCode::End, KeyModifiers::NONE));
        assert_eq!(input.field(0).unwrap().cursor_byte(), 5);
    }

    #[test]
    fn handle_key_tab_completes_single_field_path() {
        let directory = tempfile::tempdir().unwrap();
        let completed = directory.path().join("plugin-source");
        std::fs::write(&completed, "").unwrap();
        let partial = directory.path().join("plugin-s");

        let mut input = single_field_input("test");
        input
            .field_mut(0)
            .unwrap()
            .set_text(partial.to_string_lossy());
        let outcome = input.handle_key(&key_event(KeyCode::Tab, KeyModifiers::NONE));

        assert!(matches!(outcome, ModalInputOutcome::Changed));
        let field = input.field(0).unwrap();
        assert_eq!(field.text(), completed.to_string_lossy().as_ref());
        assert_eq!(field.cursor_byte(), field.text().len());
    }

    #[test]
    fn modified_tab_chords_do_not_complete_single_field_path() {
        let directory = tempfile::tempdir().unwrap();
        let completed = directory.path().join("plugin-source");
        std::fs::write(&completed, "").unwrap();
        let partial = directory
            .path()
            .join("plugin-s")
            .to_string_lossy()
            .into_owned();

        for key in [
            key_event(KeyCode::Tab, KeyModifiers::SHIFT),
            key_event(KeyCode::BackTab, KeyModifiers::NONE),
            key_event(KeyCode::Tab, KeyModifiers::CONTROL),
            key_event(KeyCode::Tab, KeyModifiers::ALT),
            key_event(KeyCode::Tab, KeyModifiers::SUPER),
        ] {
            let mut input = single_field_input("test");
            input.field_mut(0).unwrap().set_text(&partial);
            let outcome = input.handle_key(&key);
            assert!(matches!(outcome, ModalInputOutcome::Unchanged));
            assert_eq!(input.field(0).unwrap().text(), partial);
            assert_eq!(input.focused_index(), 0);
        }
    }

    #[test]
    fn canonical_paste_shortcuts_include_super_and_exclude_altgr() {
        crate::clipboard::set_clipboard_probe_hook(
            crate::clipboard::ClipboardProbeHook::no_raster(Some("foo\r\nbar")),
        );
        let mut super_paste = single_field_input("test");
        let outcome = super_paste.handle_key(&key_event(KeyCode::Char('v'), KeyModifiers::SUPER));
        crate::clipboard::clear_clipboard_probe_hook();
        assert!(matches!(outcome, ModalInputOutcome::Changed));
        assert_eq!(super_paste.field(0).unwrap().text(), "foobar");

        crate::clipboard::set_clipboard_probe_hook(
            crate::clipboard::ClipboardProbeHook::no_raster(Some("clipboard")),
        );
        let mut altgr = single_field_input("test");
        let _ = altgr.handle_key(&key_event(
            KeyCode::Char('v'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        crate::clipboard::clear_clipboard_probe_hook();
        assert_eq!(
            altgr.field(0).unwrap().text(),
            if cfg!(target_os = "windows") { "v" } else { "" }
        );
    }

    #[test]
    fn canonical_small_word_delete_differs_from_ctrl_w() {
        const URL: &str = "https://mcp.linear.app/mcp";
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            let mut input = single_field_input("test");
            input.field_mut(0).unwrap().set_text(URL);
            let outcome = input.handle_key(&key_event(KeyCode::Backspace, modifiers));
            assert!(matches!(outcome, ModalInputOutcome::Changed));
            assert_eq!(input.field(0).unwrap().text(), "https://mcp.linear.app/");
        }

        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text(URL);
        let outcome = input.handle_key(&key_event(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert!(matches!(outcome, ModalInputOutcome::Changed));
        assert_eq!(input.field(0).unwrap().text(), "");
    }

    #[test]
    fn alt_word_arrows_and_readline_bindings_are_equivalent() {
        for key in [
            key_event(KeyCode::Left, KeyModifiers::ALT),
            key_event(KeyCode::Char('b'), KeyModifiers::ALT),
            key_event(KeyCode::Left, KeyModifiers::CONTROL),
        ] {
            let mut input = single_field_input("test");
            input.field_mut(0).unwrap().set_text("hello-world");
            assert!(matches!(input.handle_key(&key), ModalInputOutcome::Changed));
            assert_eq!(input.field(0).unwrap().cursor_byte(), "hello-".len());
        }

        for key in [
            key_event(KeyCode::Right, KeyModifiers::ALT),
            key_event(KeyCode::Char('f'), KeyModifiers::ALT),
            key_event(KeyCode::Right, KeyModifiers::CONTROL),
        ] {
            let mut input = single_field_input("test");
            input.field_mut(0).unwrap().set_text("hello-world");
            let _ = input.field_mut(0).unwrap().set_cursor_byte(0);
            assert!(matches!(input.handle_key(&key), ModalInputOutcome::Changed));
            assert_eq!(input.field(0).unwrap().cursor_byte(), "hello".len());
        }
    }

    #[test]
    fn grapheme_delete_and_middle_insert_are_atomic() {
        let grapheme = "👩🏽\u{200d}💻";
        let mut input = single_field_input("test");
        input
            .field_mut(0)
            .unwrap()
            .set_text(format!("a{grapheme}b"));
        let _ = input.field_mut(0).unwrap().set_cursor_byte(1);

        assert!(matches!(
            input.handle_key(&key_event(KeyCode::Delete, KeyModifiers::NONE)),
            ModalInputOutcome::Changed
        ));
        assert_eq!(input.field(0).unwrap().text(), "ab");
        assert_eq!(input.field(0).unwrap().cursor_byte(), 1);

        assert!(matches!(
            input.handle_key(&key_event(KeyCode::Char('X'), KeyModifiers::NONE)),
            ModalInputOutcome::Changed
        ));
        assert_eq!(input.field(0).unwrap().text(), "aXb");
        assert_eq!(input.field(0).unwrap().cursor_byte(), 2);
    }

    #[test]
    fn cursor_and_handled_noop_edits_redraw_without_validation_changes() {
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text("abc");
        input.error = Some("Required: URL".to_owned());

        let outcome = input.handle_key(&key_event(KeyCode::Left, KeyModifiers::NONE));
        assert!(matches!(outcome, ModalInputOutcome::Changed));
        assert_eq!(input.field(0).unwrap().text(), "abc");
        assert_eq!(input.field(0).unwrap().cursor_byte(), 2);
        assert_eq!(input.focused_index(), 0);
        assert_eq!(input.error.as_deref(), Some("Required: URL"));

        let _ = input.handle_key(&key_event(KeyCode::Home, KeyModifiers::NONE));
        let outcome = input.handle_key(&key_event(KeyCode::Left, KeyModifiers::NONE));
        assert!(matches!(outcome, ModalInputOutcome::Changed));
        assert_eq!(input.field(0).unwrap().cursor_byte(), 0);
        assert_eq!(input.error.as_deref(), Some("Required: URL"));

        let outcome = input.handle_key(&key_event(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(matches!(outcome, ModalInputOutcome::Changed));
        assert_eq!(input.field(0).unwrap().text(), "xabc");
        assert!(input.error.is_none());
    }

    #[test]
    fn narrow_form_viewport_keeps_unicode_and_cursor_visible() {
        let grapheme = "👩🏽\u{200d}💻";
        let text = format!("1234567中e\u{301}{grapheme}b");
        let mut input = single_field_input("test");
        input.field_mut(0).unwrap().set_text(&text);
        let _ = input.field_mut(0).unwrap().set_cursor_byte(text.len() - 1);

        let area = Rect::new(0, 0, 20, 4);
        let theme = Theme::current();
        let mut buffer = Buffer::empty(area);
        let prompt_width = crate::glyphs::prompt_arrow().width();
        let editor_width = (area.width as usize - 8 - prompt_width).max(1);
        let viewport = input.field(0).unwrap().viewport(editor_width);
        let visible = &input.field(0).unwrap().text()[viewport.visible_byte_range.clone()];
        assert!(visible.contains('中'));
        assert!(visible.contains("e\u{301}"));
        assert!(visible.contains(grapheme));

        render_input_form(&mut buffer, area, &input, &theme);
        let rendered = (0..area.width).fold(String::new(), |mut line, x| {
            line.push_str(buffer[(x, 2)].symbol());
            line
        });
        assert!(rendered.contains('中'));
        assert!(rendered.contains("e\u{301}"));
        assert!(rendered.contains(grapheme));
        let text_x = 4 + prompt_width as u16;
        let cursor_x = text_x + viewport.cursor_display_column as u16;
        assert_eq!(buffer[(cursor_x, 2)].bg, theme.text_primary);
    }

    // ── Hook helpers with StatusFilter ───────────────────────────────

    fn make_hook(name: &str, source_dir: &str, disabled: bool) -> HookInfo {
        HookInfo {
            name: name.to_string(),
            event: HookEvent::PreToolUse,
            handler_type: HookHandlerType::Command,
            matcher: None,
            command: Some("/bin/true".to_string()),
            url: None,
            timeout_ms: 10_000,
            source_dir: source_dir.to_string(),
            disabled,
            disk_disabled: disabled,
            provenance: EffectiveProvenance::Disk,
        }
    }

    #[test]
    fn next_visible_hook_filter_enabled() {
        let hooks = vec![
            make_hook("a", "/src", true),  // disabled
            make_hook("b", "/src", false), // enabled
            make_hook("c", "/src", true),  // disabled
        ];
        let collapsed = std::collections::HashSet::new();
        // From index 0, next enabled hook is index 1.
        assert_eq!(
            next_visible_hook(&hooks, 0, &collapsed, StatusFilter::Enabled, ""),
            Some(1)
        );
        // From index 1, no enabled hook after it.
        assert_eq!(
            next_visible_hook(&hooks, 1, &collapsed, StatusFilter::Enabled, ""),
            None
        );
    }

    #[test]
    fn prev_visible_hook_filter_enabled() {
        let hooks = vec![
            make_hook("a", "/src", false), // enabled
            make_hook("b", "/src", true),  // disabled
            make_hook("c", "/src", false), // enabled
        ];
        let collapsed = std::collections::HashSet::new();
        // From index 2, prev enabled hook is index 0.
        assert_eq!(
            prev_visible_hook(&hooks, 2, &collapsed, StatusFilter::Enabled, ""),
            Some(0)
        );
        // From index 0, no enabled hook before it.
        assert_eq!(
            prev_visible_hook(&hooks, 0, &collapsed, StatusFilter::Enabled, ""),
            None
        );
    }

    #[test]
    fn next_visible_hook_filter_disabled() {
        let hooks = vec![
            make_hook("a", "/src", false), // enabled
            make_hook("b", "/src", true),  // disabled
            make_hook("c", "/src", false), // enabled
        ];
        let collapsed = std::collections::HashSet::new();
        // From index 0, next disabled hook is index 1.
        assert_eq!(
            next_visible_hook(&hooks, 0, &collapsed, StatusFilter::Disabled, ""),
            Some(1)
        );
    }

    #[test]
    fn next_visible_hook_filter_all_same_as_unfiltered() {
        let hooks = vec![
            make_hook("a", "/src", false),
            make_hook("b", "/src", true),
            make_hook("c", "/src", false),
        ];
        let collapsed = std::collections::HashSet::new();
        assert_eq!(
            next_visible_hook(&hooks, 0, &collapsed, StatusFilter::All, ""),
            Some(1)
        );
        assert_eq!(
            next_visible_hook(&hooks, 1, &collapsed, StatusFilter::All, ""),
            Some(2)
        );
    }

    #[test]
    fn next_visible_hook_filter_across_groups() {
        let hooks = vec![
            make_hook("a", "/src1", true),  // disabled, group 1
            make_hook("b", "/src2", false), // enabled, group 2
        ];
        let collapsed = std::collections::HashSet::new();
        // With Enabled filter, hook 0 is excluded. Only hook 1 is in groups.
        // Starting from hook 0 (filtered out), should find hook 1.
        assert_eq!(
            next_visible_hook(&hooks, 0, &collapsed, StatusFilter::Enabled, ""),
            Some(1)
        );
    }

    #[test]
    fn build_hook_groups_respects_filter() {
        let hooks = vec![
            make_hook("a", "/src", false),   // enabled
            make_hook("b", "/src", true),    // disabled
            make_hook("c", "/other", false), // enabled
        ];
        let groups = build_hook_groups(&hooks, StatusFilter::Enabled, "");
        // Two groups: /src with [0], /other with [2]. Hook 1 excluded.
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].1, vec![0]);
        assert_eq!(groups[1].1, vec![2]);

        let groups_disabled = build_hook_groups(&hooks, StatusFilter::Disabled, "");
        // One group: /src with [1].
        assert_eq!(groups_disabled.len(), 1);
        assert_eq!(groups_disabled[0].1, vec![1]);
    }

    #[test]
    fn modal_state_filters_default_to_all() {
        let state = ExtensionsModalState::new(ExtensionsTab::Hooks);
        assert_eq!(state.hooks_filter, StatusFilter::All);
        assert_eq!(state.skills_filter, StatusFilter::All);
        assert_eq!(state.mcps_filter, StatusFilter::All);
    }

    #[test]
    fn result_notice_expires_at_absolute_deadline() {
        let mut state = ExtensionsModalState::new(ExtensionsTab::Hooks);
        let now = std::time::Instant::now();
        state.result_notice = Some(ActionResultNotice {
            message: "x: updated".into(),
            entry_index: Some(0),
            expires_at: now + std::time::Duration::from_millis(2),
        });
        assert!(!state.maintain_result_notice(now), "still showing");
        assert!(state.maintain_result_notice(now + std::time::Duration::from_millis(2)));
        assert!(state.result_notice.is_none(), "cleared after expiry");
        assert!(!state.maintain_result_notice(now + std::time::Duration::from_secs(1)));
    }

    fn buffer_count(buf: &Buffer, needle: &str) -> usize {
        let area = *buf.area();
        let mut count = 0usize;
        for y in area.top()..area.bottom() {
            let mut row = String::new();
            for x in area.left()..area.right() {
                row.push_str(buf[(x, y)].symbol());
            }
            count += row.matches(needle).count();
        }
        count
    }

    #[test]
    fn toggle_scope_footer_renders_full_copy_at_standard_and_narrow_widths() {
        for (width, height) in [(120u16, 38u16), (80u16, 24u16)] {
            for has_session_override in [false, true] {
                let mut state = ExtensionsModalState::new(ExtensionsTab::McpServers);
                state.mcps_data = TabDataState::Loaded(vec![]);
                state.modal_message = Some(ModalMessage::ToggleScope {
                    message: "Disable MCP server \"echo\"?\nChoose scope: this session only (memory) or global (save to config).".into(),
                    action: ToggleScopeAction::McpServer {
                        server_name: "echo".into(),
                        enabled: false,
                    },
                    pending_entry_index: Some(0),
                    has_session_override,
                });
                let area = Rect::new(0, 0, width, height);
                let mut buf = Buffer::empty(area);
                render_extensions_modal(
                    &mut buf,
                    area,
                    &mut state,
                    None,
                    false,
                    crate::motion::FrameStamp::default(),
                );
                assert!(
                    buffer_count(&buf, "s this session only") >= 1,
                    "missing 's this session only' at {width}x{height} (has_reset={has_session_override})"
                );
                assert!(
                    buffer_count(&buf, "g global (save to config)") >= 1,
                    "missing 'g global (save to config)' at {width}x{height} (has_reset={has_session_override})"
                );
                assert!(
                    buffer_count(&buf, "Esc cancel") >= 1,
                    "missing 'Esc cancel' at {width}x{height} (has_reset={has_session_override})"
                );
                if has_session_override {
                    assert!(
                        buffer_count(&buf, "r reset to global") >= 1,
                        "missing 'r reset to global' at {width}x{height}"
                    );
                }
            }
        }
    }
}
