//! Modal input handlers: agent and extension modals
//! (hooks, plugins, marketplace, skills, MCP servers) with its actions.

use super::AgentView;
#[cfg(test)]
use super::test_fixtures;
use crate::app::actions::Action;
use crate::app::root::InputOutcome;
use crate::views::file_search::line_viewer::LineViewerState;
use crossterm::event::{KeyCode, KeyEvent};

impl AgentView {
    // -- Agents modal input handling --

    pub(super) fn handle_agents_modal_key(
        &mut self,
        key: &crossterm::event::KeyEvent,
    ) -> InputOutcome {
        let Some(ref mut state) = self.agents_modal else {
            return InputOutcome::Unchanged;
        };
        match crate::views::agents_modal::handle_agents_key(state, key) {
            crate::views::agents_modal::AgentsModalOutcome::Close => {
                self.agents_modal = None;
                InputOutcome::Changed
            }
            crate::views::agents_modal::AgentsModalOutcome::ViewAgent {
                title,
                source_path,
                content,
            } => {
                // Open the agent definition in the line viewer on top of the
                // agents modal.  The line viewer has higher input priority
                // (0a1) so it takes focus; when the user presses Esc the
                // viewer closes and the agents modal is still there.
                let viewer = if let Some(ref path) = source_path {
                    LineViewerState::open_markdown(path, None)
                } else if let Some(content) = content {
                    LineViewerState::open_markdown_content(&title, content, None)
                } else {
                    None
                };
                if let Some(mut v) = viewer {
                    v.title_override = Some(title);
                    self.line_viewer = Some(v);
                }
                InputOutcome::Changed
            }
            crate::views::agents_modal::AgentsModalOutcome::EditInEditor { path, tab } => {
                InputOutcome::Action(Action::SuspendForEditor {
                    path,
                    refresh_agents_modal: Some(tab),
                })
            }
            crate::views::agents_modal::AgentsModalOutcome::Changed => InputOutcome::Changed,
            crate::views::agents_modal::AgentsModalOutcome::Unchanged => InputOutcome::Unchanged,
        }
    }

    pub(super) fn handle_agents_modal_paste(&mut self, text: &str) -> InputOutcome {
        let Some(ref mut state) = self.agents_modal else {
            return InputOutcome::Unchanged;
        };
        match crate::views::agents_modal::handle_agents_paste(state, text) {
            crate::views::agents_modal::AgentsModalOutcome::Changed => InputOutcome::Changed,
            _ => InputOutcome::Unchanged,
        }
    }

    pub(super) fn handle_agents_modal_mouse(
        &mut self,
        mouse: &crossterm::event::MouseEvent,
    ) -> InputOutcome {
        let Some(ref mut state) = self.agents_modal else {
            return InputOutcome::Unchanged;
        };
        match crate::views::agents_modal::handle_agents_mouse(state, mouse) {
            crate::views::agents_modal::AgentsModalOutcome::Close => {
                self.agents_modal = None;
                InputOutcome::Changed
            }
            crate::views::agents_modal::AgentsModalOutcome::ViewAgent { .. }
            | crate::views::agents_modal::AgentsModalOutcome::EditInEditor { .. } => {
                // Mouse interactions don't trigger view/edit — ignore.
                InputOutcome::Unchanged
            }
            crate::views::agents_modal::AgentsModalOutcome::Changed => InputOutcome::Changed,
            crate::views::agents_modal::AgentsModalOutcome::Unchanged => InputOutcome::Unchanged,
        }
    }

    // -- Hooks/plugins modal input handling --

    fn log_extensions_modal_action(
        &self,
        action: &str,
        input_method: diagnostics::events::ExtensionsInputMethod,
    ) {
        self.log_extensions_modal_action_with(action, input_method, None, None);
    }

    fn log_extensions_modal_action_with(
        &self,
        action: &str,
        input_method: diagnostics::events::ExtensionsInputMethod,
        target: Option<String>,
        enabled: Option<bool>,
    ) {
        if let Some(ref state) = self.extensions_modal {
            diagnostics::session_ctx::log_event(diagnostics::events::ExtensionsModalAction {
                tab: state.active_tab.diagnostics_tab(),
                action: action.into(),
                input_method,
                target,
                enabled,
            });
        }
    }

    fn log_extensions_modal_resolved_action(
        &self,
        ch: char,
        action: &crate::views::extensions_modal::ButtonAction,
        input_method: diagnostics::events::ExtensionsInputMethod,
    ) {
        if let Some(ref state) = self.extensions_modal
            && let Some(label) =
                crate::views::extensions_modal::action_diagnostics_label(state.active_tab, ch)
        {
            let (target, enabled) = Self::extensions_action_target(state, action);
            self.log_extensions_modal_action_with(&label, input_method, target, enabled);
        }
    }

    fn extensions_action_target(
        state: &crate::views::extensions_modal::ExtensionsModalState,
        action: &crate::views::extensions_modal::ButtonAction,
    ) -> (Option<String>, Option<bool>) {
        use crate::views::extensions_modal::{ButtonAction, TabDataState};

        let next_enabled = matches!(
            action,
            ButtonAction::ToggleSelectedHook
                | ButtonAction::ToggleSelectedSkill
                | ButtonAction::ToggleSelectedMcpServer
        )
        .then(|| state.selected_item_enabled().map(|on| !on))
        .flatten();

        match action {
            ButtonAction::ToggleSelectedHook | ButtonAction::RemoveSelectedHook => {
                if let TabDataState::Loaded(ref data) = state.hooks_data {
                    if let Some(source_dir) = state.selected_group_key() {
                        let (label, _) =
                            crate::views::extensions_modal::derive_source_label(source_dir);
                        return (Some(label), next_enabled);
                    }
                    if let Some(idx) = state.selected_data_index()
                        && let Some(hook) = data.hooks.get(idx)
                    {
                        let label = if matches!(action, ButtonAction::ToggleSelectedHook)
                            && state.hooks_collapsed_groups.contains(&hook.source_dir)
                        {
                            let (label, _) =
                                crate::views::extensions_modal::derive_source_label(
                                    &hook.source_dir,
                                );
                            label
                        } else {
                            hook.name.clone()
                        };
                        return (Some(label), next_enabled);
                    }
                }
                (None, None)
            }
            ButtonAction::ToggleSelectedSkill => {
                if let TabDataState::Loaded(ref skills) = state.skills_data
                    && let Some(idx) = state.selected_data_index()
                    && let Some(skill) = skills.get(idx)
                {
                    (Some(skill.dedup_key()), next_enabled)
                } else {
                    (None, None)
                }
            }
            ButtonAction::ToggleSelectedMcpServer
            | ButtonAction::RemoveSelectedMcpServer
            | ButtonAction::SetupSelectedMcpServer => {
                let TabDataState::Loaded(ref servers) = state.mcps_data else {
                    return (None, None);
                };
                if matches!(action, ButtonAction::ToggleSelectedMcpServer)
                    && let Some((si, ti)) = state.selected_mcp_tool()
                {
                    return if let Some(server) = servers.get(si)
                        && let Some(tool) = server.tools.get(ti)
                    {
                        (Some(format!("{}/{}", server.name, tool.name)), next_enabled)
                    } else {
                        (None, None)
                    };
                }
                if let Some(idx) = state.selected_data_index()
                    && let Some(server) = servers.get(idx)
                {
                    (Some(server.name.clone()), next_enabled)
                } else {
                    (None, None)
                }
            }
            _ => (None, None),
        }
    }

    pub(super) fn handle_extensions_modal_key(
        &mut self,
        key: &crossterm::event::KeyEvent,
    ) -> InputOutcome {
        // Handle modal messages (errors and confirmations) FIRST, before
        // the pending_action guard. Some error paths (e.g. structured
        // OutcomeStatus::ValidationError) leave pending_action set when
        // they raise the error, so the in-flight guard would otherwise
        // swallow every key and prevent the user from dismissing the
        // error.
        if self
            .extensions_modal
            .as_ref()
            .is_some_and(|s| s.modal_message.is_some())
        {
            if let Some(ref mut state) = self.extensions_modal {
                use crate::views::extensions_modal::ModalMessage;
                match (&state.modal_message, key.code) {
                    (
                        Some(ModalMessage::Confirmation {
                            action,
                            pending_entry_index,
                            ..
                        }),
                        KeyCode::Char('y'),
                    ) => {
                        let action = action.clone();
                        let pending_entry_index = *pending_entry_index;
                        state.modal_message = None;
                        return self.confirm_extensions_modal_action(action, pending_entry_index);
                    }
                    (
                        Some(ModalMessage::ToggleScope {
                            action,
                            pending_entry_index,
                            ..
                        }),
                        KeyCode::Char('s' | 'S'),
                    ) => {
                        let action = action.clone();
                        let pending_entry_index = *pending_entry_index;
                        state.modal_message = None;
                        return self.apply_extensions_toggle_scope(
                            action,
                            grow_runtime::OverrideScopeKind::Session,
                            pending_entry_index,
                        );
                    }
                    (
                        Some(ModalMessage::ToggleScope {
                            action,
                            pending_entry_index,
                            ..
                        }),
                        KeyCode::Char('g' | 'G'),
                    ) => {
                        let action = action.clone();
                        let pending_entry_index = *pending_entry_index;
                        state.modal_message = None;
                        return self.apply_extensions_toggle_scope(
                            action,
                            grow_runtime::OverrideScopeKind::GlobalDisk,
                            pending_entry_index,
                        );
                    }
                    (
                        Some(ModalMessage::ToggleScope {
                            action,
                            pending_entry_index,
                            has_session_override: true,
                            ..
                        }),
                        KeyCode::Char('r' | 'R'),
                    ) => {
                        let action = action.clone();
                        let pending_entry_index = *pending_entry_index;
                        state.modal_message = None;
                        return self.reset_extensions_toggle_override(action, pending_entry_index);
                    }
                    _ => {
                        // Dismissing the error/confirmation also clears
                        // the in-flight "[processing]" badge — the action
                        // is done and the user has acknowledged.
                        state.modal_message = None;
                        state.pending_action = None;
                        state.pending_entry_index = None;
                    }
                }
            }
            return InputOutcome::Changed;
        }

        // Block all action keys while an action is in-flight (no error
        // overlay is showing — that case is handled above). Esc closes the
        // modal so a hung list/refresh cannot trap the user; background
        // work (auth, refresh) continues without the UI lock.
        if self
            .extensions_modal
            .as_ref()
            .is_some_and(|s| s.pending_action.is_some())
        {
            return match key.code {
                KeyCode::Esc => {
                    self.extensions_modal = None;
                    InputOutcome::Changed
                }
                _ => InputOutcome::Changed,
            };
        }

        // If in setup or input mode, route to the form handler.
        if self
            .extensions_modal
            .as_ref()
            .is_some_and(|s| s.mcp_setup.is_some())
        {
            return self.handle_mcp_setup_key(key);
        }
        if self
            .extensions_modal
            .as_ref()
            .is_some_and(|s| s.input.is_some())
        {
            return self.handle_modal_input_key(key);
        }

        // Route chrome keys through ModalWindow first (mirrors the mouse path).
        // Handles Esc -> CloseRequested and h/l (or L/R when not tabs-focused)
        // -> fold outcomes when FoldInfo provided.
        // When the tab bar has been focused via Up/Down (`window.tabs_focused`),
        // Left/Right are left as Unhandled here so they reach picker input
        // which cycles tabs only while the tab list is selected.
        // This restores default L/R = expand/collapse on the selected item
        // unless the user has explicitly navigated focus to the tabs with arrows.
        {
            let state = self.extensions_modal.as_mut().unwrap();
            let labels: Vec<&str> = crate::views::extensions_modal::ExtensionsTab::ALL
                .iter()
                .map(|t| t.label())
                .collect();
            // Build FoldInfo from the focused entry's state. When search is
            // active or the tab bar is focused via Up/Down, fold_info is None
            // so h/l/L/R return Unhandled and fall through (picker handles
            // tabs or search cursor for arrows; L/R on content do expand/collapse).
            let fold_info = if state.picker_state.search_active || state.window.tabs_focused {
                None
            } else {
                let sel = state.picker_state.selected;
                if state
                    .entry_non_selectable
                    .get(sel)
                    .copied()
                    .unwrap_or(false)
                {
                    None
                } else {
                    let group_key = state
                        .entry_group_keys
                        .get(sel)
                        .and_then(|k| k.as_ref())
                        .cloned();
                    if let Some(ref gk) = group_key {
                        let is_expanded = state.is_group_expanded(sel, gk);
                        Some(crate::views::modal_window::FoldInfo {
                            collapsible: true,
                            expanded: is_expanded,
                            has_details: false,
                            details_expanded: false,
                            // Group headers are top-level in the extensions
                            // modal (no nesting).
                            parent_index: None,
                        })
                    } else {
                        // Leaf item: can have expandable detail fields.
                        let details_expanded = state.picker_state.expanded.contains(&sel);
                        let parent = (0..sel).rev().find(|&i| {
                            state
                                .entry_group_keys
                                .get(i)
                                .and_then(|k| k.as_ref())
                                .is_some()
                        });
                        Some(crate::views::modal_window::FoldInfo {
                            collapsible: false,
                            expanded: false,
                            has_details: true,
                            details_expanded,
                            parent_index: parent,
                        })
                    }
                }
            };
            let config = crate::views::modal_window::ModalWindowConfig {
                // Empty title — matches the renderer in extensions_modal.rs
                // which uses the tab bar to identify the modal contents.
                // Keep these in sync so future changes to handle_modal_key
                // that read `title` (e.g. for accessibility announcements)
                // see the same value the user sees.
                title: "",
                tabs: Some(&labels),
                shortcuts: &[],
                sizing: crate::views::modal_window::ModalSizing::default(),
                fold_info,
            };
            let outcome =
                crate::views::modal_window::handle_modal_key(&mut state.window, key, &config);
            match outcome {
                crate::views::modal_window::ModalWindowOutcome::CloseRequested => {
                    if state.picker_state.query().is_empty() && !state.picker_state.search_active {
                        self.extensions_modal = None;
                        return InputOutcome::Changed;
                    }
                }
                crate::views::modal_window::ModalWindowOutcome::CollapseGroup => {
                    let sel = state.picker_state.selected;
                    if let Some(gk) = state
                        .entry_group_keys
                        .get(sel)
                        .and_then(|k| k.as_ref())
                        .cloned()
                        && self.extensions_modal_set_collapsed(sel, &gk, true)
                    {
                        self.log_extensions_modal_action(
                            "collapse",
                            diagnostics::events::ExtensionsInputMethod::Keyboard,
                        );
                    }
                    return InputOutcome::Changed;
                }
                crate::views::modal_window::ModalWindowOutcome::ExpandGroup => {
                    let sel = state.picker_state.selected;
                    if let Some(gk) = state
                        .entry_group_keys
                        .get(sel)
                        .and_then(|k| k.as_ref())
                        .cloned()
                        && self.extensions_modal_set_collapsed(sel, &gk, false)
                    {
                        self.log_extensions_modal_action(
                            "expand",
                            diagnostics::events::ExtensionsInputMethod::Keyboard,
                        );
                    }
                    return InputOutcome::Changed;
                }
                crate::views::modal_window::ModalWindowOutcome::CollapseDetails => {
                    let sel = state.picker_state.selected;
                    state.picker_state.expanded.remove(&sel);
                    state.picker_state.scroll_offset = None;
                    self.log_extensions_modal_action(
                        "collapse",
                        diagnostics::events::ExtensionsInputMethod::Keyboard,
                    );
                    return InputOutcome::Changed;
                }
                crate::views::modal_window::ModalWindowOutcome::ExpandDetails => {
                    let sel = state.picker_state.selected;
                    state.picker_state.expanded.insert(sel);
                    state.picker_state.scroll_offset = None;
                    self.log_extensions_modal_action(
                        "expand",
                        diagnostics::events::ExtensionsInputMethod::Keyboard,
                    );
                    return InputOutcome::Changed;
                }
                crate::views::modal_window::ModalWindowOutcome::JumpToParent(idx) => {
                    state.picker_state.selected = idx;
                    state.picker_state.scroll_offset = None;
                    return InputOutcome::Changed;
                }
                _ => {
                    // Unhandled and other outcomes fall through to picker.
                }
            }
        }

        // Delegate navigation/search/tab/filter/action to handle_picker_input.
        let Some(state) = self.extensions_modal.as_mut() else {
            return InputOutcome::Changed;
        };

        // Build the same config as the renderer.
        let labels: Vec<&str> = crate::views::extensions_modal::ExtensionsTab::ALL
            .iter()
            .map(|t| t.label())
            .collect();
        let active_idx = crate::views::extensions_modal::ExtensionsTab::ALL
            .iter()
            .position(|t| *t == state.active_tab)
            .unwrap_or(0);
        let has_filter = matches!(
            state.active_tab,
            crate::views::extensions_modal::ExtensionsTab::Hooks
                | crate::views::extensions_modal::ExtensionsTab::McpServers
        );
        let filter = match state.active_tab {
            crate::views::extensions_modal::ExtensionsTab::Hooks => state.hooks_filter,
            crate::views::extensions_modal::ExtensionsTab::McpServers => state.mcps_filter,
            _ => crate::views::extensions_modal::StatusFilter::All,
        };
        let action_keys = crate::views::extensions_modal::extensions_action_keys(state.active_tab);
        let entry_count = state.entry_data_indices.len();
        let non_selectable_owned = Self::extensions_modal_non_selectable_mask(state, entry_count);
        let non_selectable = &non_selectable_owned;
        let clickable_owned =
            Self::extensions_modal_non_selectable_clickable_mask(state, entry_count);
        let non_selectable_clickable = &clickable_owned;

        let config = crate::views::picker::PickerConfig {
            title: None,
            show_search_hint: true,
            expandable: true,
            esc_clears_query: true,
            shortcuts: Some(crate::views::picker::picker_shortcuts()),
            pending_hint: None,
            shortcuts_area: None,
            non_selectable,
            non_selectable_clickable,
            tabs: Some(&labels),
            active_tab: active_idx,
            filter_label: if has_filter {
                Some(filter.label())
            } else {
                None
            },
            filter_key_hint: if has_filter { Some("f") } else { None },
            filter_active: filter != crate::views::extensions_modal::StatusFilter::All,
            header_note: None,
            action_keys: &action_keys,
            disable_search: false,
            compact_bottom_bar: false,
            // Skills-tab letters double as quick keys today and the
            // tab feels noisy when typing a single letter immediately
            // commits a query. Require explicit `/` (or click) to
            // activate search there.
            search_only_on_slash: state.active_tab
                == crate::views::extensions_modal::ExtensionsTab::Skills,
            vim_normal_first: crate::appearance::cache::load_vim_mode(),
        };

        let ev = crossterm::event::Event::Key(*key);
        let outcome = crate::views::picker::handle_picker_input(
            &ev,
            &mut state.picker_state,
            entry_count,
            &config,
        );

        // Search state now lives directly in picker_state (no sync needed).

        match outcome {
            crate::views::picker::PickerOutcome::Closed => {
                self.extensions_modal = None;
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::TabChanged(idx) => {
                if let Some(ref mut state) = self.extensions_modal
                    && let Some(&tab) = crate::views::extensions_modal::ExtensionsTab::ALL.get(idx)
                {
                    // switch_tab also clears the Add form, error
                    // overlay, and pending [processing] badge so the
                    // new tab opens in a clean browse view.
                    state.switch_tab(tab);
                    state.window.tabs_focused = state.picker_state.tabs_focused;
                }
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::FilterCycled => {
                let mut cycled = false;
                if let Some(ref mut state) = self.extensions_modal {
                    cycled = match state.active_tab {
                        crate::views::extensions_modal::ExtensionsTab::Hooks => {
                            state.hooks_filter = state.hooks_filter.next();
                            true
                        }
                        crate::views::extensions_modal::ExtensionsTab::McpServers => {
                            state.mcps_filter = state.mcps_filter.next();
                            true
                        }
                        _ => false,
                    };
                    // Reset selection after filter change.
                    state.picker_state.selected = 0;
                    state.picker_state.scroll_offset = None;
                    state.picker_state.tabs_focused = false;
                }
                if cycled {
                    self.log_extensions_modal_action(
                        "filter",
                        diagnostics::events::ExtensionsInputMethod::Keyboard,
                    );
                }
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::Action(ch) => {
                if let Some(action) = self
                    .extensions_modal
                    .as_ref()
                    .and_then(|s| crate::views::extensions_modal::resolve_key(s.active_tab, ch))
                {
                    self.log_extensions_modal_resolved_action(
                        ch,
                        &action,
                        diagnostics::events::ExtensionsInputMethod::Keyboard,
                    );
                    self.execute_modal_button_action(action)
                } else {
                    InputOutcome::Changed
                }
            }
            crate::views::picker::PickerOutcome::Selected(_)
            | crate::views::picker::PickerOutcome::Expand(_) => {
                self.extensions_modal_expand(diagnostics::events::ExtensionsInputMethod::Keyboard)
            }
            crate::views::picker::PickerOutcome::Collapse(_) => {
                self.extensions_modal_toggle_fold(
                    diagnostics::events::ExtensionsInputMethod::Keyboard,
                );
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::NonSelectableClick(idx) => {
                self.extensions_modal_toggle_mcp_section_at(
                    idx,
                    diagnostics::events::ExtensionsInputMethod::Keyboard,
                );
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::Copy(_) => InputOutcome::Changed,
            crate::views::picker::PickerOutcome::SubmitQuery => InputOutcome::Changed,
            crate::views::picker::PickerOutcome::Changed
            | crate::views::picker::PickerOutcome::QueryChanged => InputOutcome::Changed,
            crate::views::picker::PickerOutcome::Unchanged => InputOutcome::Unchanged,
        }
    }

    fn handle_mcp_setup_key(&mut self, key: &KeyEvent) -> InputOutcome {
        use crate::views::extensions_modal::McpSetupOutcome;

        let Some(ref mut state) = self.extensions_modal else {
            return InputOutcome::Unchanged;
        };
        let Some(ref mut setup) = state.mcp_setup else {
            return InputOutcome::Unchanged;
        };

        match setup.handle_key(key) {
            McpSetupOutcome::Changed => InputOutcome::Changed,
            McpSetupOutcome::Unchanged => InputOutcome::Unchanged,
            McpSetupOutcome::Cancel => {
                state.mcp_setup = None;
                InputOutcome::Changed
            }
            McpSetupOutcome::Submit => {
                let Some(values) = setup.values() else {
                    setup.error = Some("Select an option".to_string());
                    return InputOutcome::Changed;
                };
                let server_name = setup.server_name.clone();
                state.mcp_setup = None;
                state.pending_action = Some(format!("Authenticating {server_name}..."));
                state.pending_entry_index = None;
                InputOutcome::Action(Action::McpSetupSubmit {
                    server_name,
                    values,
                })
            }
        }
    }

    /// Handle key events while the modal is in input mode (text field active).
    fn handle_modal_input_key(&mut self, key: &KeyEvent) -> InputOutcome {
        use crate::views::extensions_modal::ModalInputOutcome;

        let Some(ref mut state) = self.extensions_modal else {
            return InputOutcome::Unchanged;
        };
        let Some(ref mut input) = state.input else {
            return InputOutcome::Unchanged;
        };

        match input.handle_key(key) {
            ModalInputOutcome::Changed => InputOutcome::Changed,
            ModalInputOutcome::Unchanged => InputOutcome::Unchanged,
            ModalInputOutcome::Cancel => {
                state.input = None;
                InputOutcome::Changed
            }
            ModalInputOutcome::Submit {
                command_prefix,
                field_texts,
            } => {
                state.input = None;
                if let Some(action) = crate::views::extensions_modal::build_action_from_input(
                    &command_prefix,
                    &field_texts,
                ) {
                    self.execute_modal_button_action(action)
                } else {
                    InputOutcome::Changed
                }
            }
        }
    }

    /// Handle a bracketed-paste event while the hooks/plugins modal is open.
    ///
    /// Routes pasted text to the inline input field (when active) or the
    /// search query (when search mode is active). Without this, the native
    /// paste shortcut (Cmd-V / Shift-Insert) is swallowed because the modal
    /// intercept only routes `Event::Key` and `Event::Mouse` by default.
    pub(super) fn handle_extensions_modal_paste(&mut self, text: &str) -> InputOutcome {
        let Some(ref mut state) = self.extensions_modal else {
            return InputOutcome::Unchanged;
        };
        if state.modal_message.is_some() || state.pending_action.is_some() {
            return InputOutcome::Unchanged;
        }
        if state.apply_paste(text) {
            InputOutcome::Changed
        } else {
            InputOutcome::Unchanged
        }
    }

    /// Handle a mouse event while the hooks/plugins modal is open.
    ///
    /// - Clicks on tabs switch the active tab.
    /// - Clicks outside the popup close it.
    /// - Everything else is consumed.
    pub(super) fn handle_extensions_modal_mouse(
        &mut self,
        mouse: &crossterm::event::MouseEvent,
    ) -> InputOutcome {
        use crossterm::event::MouseEventKind;

        // Route chrome events (close button, tabs, click-outside) through
        // the shared ModalWindow handler first.
        let chrome_shortcut_ch: Option<char> = {
            let state = self.extensions_modal.as_mut().unwrap();
            let outcome = crate::views::modal_window::handle_modal_mouse(
                &mut state.window,
                mouse.kind,
                mouse.column,
                mouse.row,
            );
            match outcome {
                crate::views::modal_window::ModalWindowOutcome::CloseRequested => {
                    self.extensions_modal = None;
                    return InputOutcome::Changed;
                }
                crate::views::modal_window::ModalWindowOutcome::TabChanged(idx) => {
                    if let Some(&tab) = crate::views::extensions_modal::ExtensionsTab::ALL.get(idx)
                    {
                        // Clears Add form, error overlay, and pending
                        // badge in addition to resetting picker state.
                        state.switch_tab(tab);
                        // Clicking a tab implies interaction with the tab list;
                        // show the focused highlight and keep arrow nav on tabs.
                        state.picker_state.tabs_focused = true;
                        state.window.tabs_focused = true;
                    }
                    return InputOutcome::Changed;
                }
                crate::views::modal_window::ModalWindowOutcome::Handled => {
                    return InputOutcome::Changed;
                }
                crate::views::modal_window::ModalWindowOutcome::ShortcutActivated(id) => {
                    // Footer shortcut IDs 100+ map to action_keys.
                    // Resolve the char here; dispatch after the borrow
                    // is released so execute_modal_button_action can
                    // take &mut self.
                    if id == 98 {
                        // "Tab/Shift+Tab tabs" hint — cycle to the next
                        // tab, mirroring the Tab keypress flow.
                        let all = crate::views::extensions_modal::ExtensionsTab::ALL;
                        let cur = all.iter().position(|&t| t == state.active_tab).unwrap_or(0);
                        let next = (cur + 1) % all.len();
                        if let Some(&tab) = all.get(next) {
                            // Clears Add form, error overlay, and
                            // pending badge in addition to resetting
                            // picker state.
                            state.switch_tab(tab);
                            state.picker_state.tabs_focused = true;
                            state.window.tabs_focused = true;
                        }
                        return InputOutcome::Changed;
                    } else if id == 99 {
                        // "Esc close" shortcut — signal close via sentinel.
                        Some('\x00')
                    } else if id >= 100 {
                        let keys = crate::views::extensions_modal::extensions_action_keys(
                            state.active_tab,
                        );
                        keys.get(id - 100).map(|&(ch, _)| ch)
                    } else {
                        None
                    }
                }
                _ => None, // Unhandled — fall through to picker
            }
        };
        // Dispatch shortcut click (if any) now that the &mut borrow is released.
        if let Some(ch) = chrome_shortcut_ch {
            if ch == '\x00' {
                // "Esc close" shortcut clicked.
                self.extensions_modal = None;
                return InputOutcome::Changed;
            }
            // Block action shortcuts while an action is in-flight
            // (mirrors the keyboard guard in handle_extensions_modal_key).
            if self
                .extensions_modal
                .as_ref()
                .is_some_and(|s| s.pending_action.is_some())
            {
                return InputOutcome::Changed;
            }
            if let Some(action) = self
                .extensions_modal
                .as_ref()
                .and_then(|s| crate::views::extensions_modal::resolve_key(s.active_tab, ch))
            {
                self.log_extensions_modal_resolved_action(
                    ch,
                    &action,
                    diagnostics::events::ExtensionsInputMethod::Mouse,
                );
                return self.execute_modal_button_action(action);
            }
            return InputOutcome::Changed;
        }

        let Some(ref mut state) = self.extensions_modal else {
            return InputOutcome::Changed;
        };

        // Modal overlay covers picker rows but not their hit-rects: dismiss
        // on any mouse-down so a click-through doesn't re-trigger the row
        // underneath (which can re-fire actions on the selected row).
        if state.modal_message.is_some()
            && matches!(
                mouse.kind,
                MouseEventKind::Down(crossterm::event::MouseButton::Left)
                    | MouseEventKind::Down(crossterm::event::MouseButton::Right)
                    | MouseEventKind::Down(crossterm::event::MouseButton::Middle)
            )
        {
            // Mirror the keyboard dismissal path: clearing the
            // error/confirmation also clears the in-flight
            // "[processing]" badge so the mouse and keyboard paths
            // agree on what dismiss means.
            state.modal_message = None;
            state.pending_action = None;
            state.pending_entry_index = None;
            return InputOutcome::Changed;
        }

        // Build the same config as the renderer/key handler.
        let labels: Vec<&str> = crate::views::extensions_modal::ExtensionsTab::ALL
            .iter()
            .map(|t| t.label())
            .collect();
        let active_idx = crate::views::extensions_modal::ExtensionsTab::ALL
            .iter()
            .position(|t| *t == state.active_tab)
            .unwrap_or(0);
        let has_filter = matches!(
            state.active_tab,
            crate::views::extensions_modal::ExtensionsTab::Hooks
                | crate::views::extensions_modal::ExtensionsTab::McpServers
        );
        let filter = match state.active_tab {
            crate::views::extensions_modal::ExtensionsTab::Hooks => state.hooks_filter,
            crate::views::extensions_modal::ExtensionsTab::McpServers => state.mcps_filter,
            _ => crate::views::extensions_modal::StatusFilter::All,
        };
        let action_keys: Vec<(char, &str)> = vec![]; // No action keys for mouse
        let entry_count = state.entry_data_indices.len();
        let non_selectable_owned = Self::extensions_modal_non_selectable_mask(state, entry_count);
        let non_selectable = &non_selectable_owned;
        let clickable_owned =
            Self::extensions_modal_non_selectable_clickable_mask(state, entry_count);
        let non_selectable_clickable = &clickable_owned;

        let config = crate::views::picker::PickerConfig {
            title: None,
            show_search_hint: true,
            expandable: true,
            esc_clears_query: true,
            shortcuts: Some(crate::views::picker::picker_shortcuts()),
            pending_hint: None,
            shortcuts_area: None,
            non_selectable,
            non_selectable_clickable,
            tabs: Some(&labels),
            active_tab: active_idx,
            filter_label: if has_filter {
                Some(filter.label())
            } else {
                None
            },
            filter_key_hint: if has_filter { Some("f") } else { None },
            filter_active: filter != crate::views::extensions_modal::StatusFilter::All,
            header_note: None,
            action_keys: &action_keys,
            disable_search: false,
            compact_bottom_bar: false,
            // Same gate as the keyboard handler — keep behavior
            // consistent so a mouse-driven tab switch doesn't change
            // the typing semantics on Skills.
            search_only_on_slash: state.active_tab
                == crate::views::extensions_modal::ExtensionsTab::Skills,
            vim_normal_first: crate::appearance::cache::load_vim_mode(),
        };

        let ev = crossterm::event::Event::Mouse(*mouse);
        let outcome = crate::views::picker::handle_picker_input(
            &ev,
            &mut state.picker_state,
            entry_count,
            &config,
        );

        // Hover states are managed by ModalWindow (close) and picker (filter).

        match outcome {
            crate::views::picker::PickerOutcome::Closed => {
                self.extensions_modal = None;
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::TabChanged(idx) => {
                if let Some(ref mut state) = self.extensions_modal
                    && let Some(&tab) = crate::views::extensions_modal::ExtensionsTab::ALL.get(idx)
                {
                    // Clears Add form, error overlay, and pending
                    // badge in addition to resetting picker state.
                    state.switch_tab(tab);
                    // Mouse-driven tab switch via picker hit area → treat tabs as focused.
                    state.picker_state.tabs_focused = true;
                    state.window.tabs_focused = true;
                }
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::FilterCycled => {
                let mut cycled = false;
                if let Some(ref mut state) = self.extensions_modal {
                    cycled = match state.active_tab {
                        crate::views::extensions_modal::ExtensionsTab::Hooks => {
                            state.hooks_filter = state.hooks_filter.next();
                            true
                        }
                        crate::views::extensions_modal::ExtensionsTab::McpServers => {
                            state.mcps_filter = state.mcps_filter.next();
                            true
                        }
                        _ => false,
                    };
                    state.picker_state.selected = 0;
                    state.picker_state.scroll_offset = None;
                }
                if cycled {
                    self.log_extensions_modal_action(
                        "filter",
                        diagnostics::events::ExtensionsInputMethod::Mouse,
                    );
                }
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::Selected(_)
            | crate::views::picker::PickerOutcome::Expand(_) => {
                self.extensions_modal_expand(diagnostics::events::ExtensionsInputMethod::Mouse)
            }
            crate::views::picker::PickerOutcome::NonSelectableClick(idx) => {
                self.extensions_modal_toggle_mcp_section_at(
                    idx,
                    diagnostics::events::ExtensionsInputMethod::Mouse,
                );
                InputOutcome::Changed
            }
            crate::views::picker::PickerOutcome::Changed
            | crate::views::picker::PickerOutcome::QueryChanged => InputOutcome::Changed,
            crate::views::picker::PickerOutcome::Unchanged => InputOutcome::Unchanged,
            _ => InputOutcome::Changed,
        }
    }

    /// Toggle fold on an MCP section header row (clicked, not keyboard-selected).
    fn extensions_modal_toggle_mcp_section_at(
        &mut self,
        entry_idx: usize,
        input_method: diagnostics::events::ExtensionsInputMethod,
    ) {
        let Some(ref mut state) = self.extensions_modal else {
            return;
        };
        if state.active_tab != crate::views::extensions_modal::ExtensionsTab::McpServers {
            return;
        }
        let Some(gk) = state
            .entry_group_keys
            .get(entry_idx)
            .and_then(|k| k.as_ref())
            .map(|s| s.as_str())
        else {
            return;
        };
        if !gk.starts_with("mcp-section:") {
            return;
        }
        let expanded = if state.mcps_collapsed_sections.remove(gk) {
            // was collapsed → now expanded
            true
        } else {
            state.mcps_collapsed_sections.insert(gk.to_string());
            false
        };
        state.picker_state.scroll_offset = None;
        self.log_extensions_modal_action(
            if expanded { "expand" } else { "collapse" },
            input_method,
        );
    }

    /// Non-selectable mask for the extensions modal picker (from last render).
    fn extensions_modal_non_selectable_mask(
        state: &crate::views::extensions_modal::ExtensionsModalState,
        entry_count: usize,
    ) -> Vec<bool> {
        if state.entry_non_selectable.len() == entry_count {
            return state.entry_non_selectable.clone();
        }
        (0..entry_count)
            .map(|i| {
                state
                    .entry_group_keys
                    .get(i)
                    .and_then(|k| k.as_deref())
                    .is_some_and(|k| k.starts_with("mcp-section:"))
            })
            .collect()
    }

    fn extensions_modal_non_selectable_clickable_mask(
        state: &crate::views::extensions_modal::ExtensionsModalState,
        entry_count: usize,
    ) -> Vec<bool> {
        if state.entry_non_selectable_clickable.len() == entry_count {
            return state.entry_non_selectable_clickable.clone();
        }
        (0..entry_count)
            .map(|i| {
                state
                    .entry_group_keys
                    .get(i)
                    .and_then(|k| k.as_deref())
                    .is_some_and(|k| k.starts_with("mcp-section:"))
            })
            .collect()
    }

    /// Expand or collapse the selected row.
    fn extensions_modal_expand(
        &mut self,
        input_method: diagnostics::events::ExtensionsInputMethod,
    ) -> InputOutcome {
        self.extensions_modal_toggle_fold(input_method);
        InputOutcome::Changed
    }

    /// Toggle the fold state of the selected entry in the extensions modal.
    ///
    /// Used by Enter/click/space to toggle expand/collapse. Group headers
    /// toggle their collapsed state; leaf items toggle detail-field expansion.
    fn extensions_modal_toggle_fold(
        &mut self,
        input_method: diagnostics::events::ExtensionsInputMethod,
    ) {
        let Some(ref mut state) = self.extensions_modal else {
            return;
        };
        let sel = state.picker_state.selected;
        let group_key = state
            .entry_group_keys
            .get(sel)
            .and_then(|k| k.as_ref())
            .cloned();

        if let Some(gk) = group_key {
            let is_expanded = state.is_group_expanded(sel, &gk);
            // `set_collapsed`'s third arg is the NEW collapsed state.
            // When currently expanded → new state is collapsed (true);
            // when currently collapsed → new state is expanded (false).
            // That value equals `is_expanded` directly. Using `!is_expanded`
            // (the previous code) made `e`/Enter/Space/click into a no-op
            // for every collapsible header (MCP servers, marketplace
            // sources, hooks groups).
            if self.extensions_modal_set_collapsed(sel, &gk, is_expanded) {
                self.log_extensions_modal_action(
                    if is_expanded { "collapse" } else { "expand" },
                    input_method,
                );
            }
        } else {
            // Leaf item: toggle detail fields.
            state.picker_state.scroll_offset = None;
            let expanded = if state.picker_state.expanded.contains(&sel) {
                state.picker_state.expanded.remove(&sel);
                false
            } else {
                state.picker_state.expanded.insert(sel);
                true
            };
            self.log_extensions_modal_action(
                if expanded { "expand" } else { "collapse" },
                input_method,
            );
        }
    }

    /// Set the collapsed state for a group key in the extensions modal.
    fn extensions_modal_set_collapsed(
        &mut self,
        sel: usize,
        group_key: &str,
        collapsed: bool,
    ) -> bool {
        let Some(ref mut state) = self.extensions_modal else {
            return false;
        };
        state.picker_state.scroll_offset = None;
        match state.active_tab {
            crate::views::extensions_modal::ExtensionsTab::Hooks => {
                if collapsed {
                    state.hooks_collapsed_groups.insert(group_key.to_string())
                } else {
                    state.hooks_collapsed_groups.remove(group_key)
                }
            }
            crate::views::extensions_modal::ExtensionsTab::McpServers => {
                if group_key.starts_with("mcp-section:") {
                    if collapsed {
                        state.mcps_collapsed_sections.insert(group_key.to_string())
                    } else {
                        state.mcps_collapsed_sections.remove(group_key)
                    }
                } else if let Some(si) =
                    crate::views::extensions_modal::parse_mcp_tools_server_index(group_key)
                {
                    if collapsed {
                        state.mcps_tools_expanded.remove(&si)
                    } else {
                        state.mcps_tools_expanded.insert(si)
                    }
                } else {
                    false
                }
            }
            _ => {
                if collapsed {
                    state.picker_state.expanded.remove(&sel)
                } else {
                    state.picker_state.expanded.insert(sel)
                }
            }
        }
    }

    /// Execute a modal button action — dispatches to runtime effect.
    fn execute_modal_button_action(
        &mut self,
        action: crate::views::extensions_modal::ButtonAction,
    ) -> InputOutcome {
        use crate::views::extensions_modal::{ButtonAction, ModalInput, TabDataState};

        if let Some(ref mut state) = self.extensions_modal {
            state.result_notice = None;
        }

        match action {
            ButtonAction::HooksAction(hooks_action) => {
                if let Some(ref mut state) = self.extensions_modal {
                    state.modal_message = None;
                    if matches!(hooks_action, grow_runtime::types::HooksAction::Reload) {
                        state.pending_action = Some("Reloading...".into());
                        state.pending_entry_index = None;
                        state.hooks_data = TabDataState::Loading;
                    } else {
                        state.pending_action = Some("Processing...".into());
                        state.pending_entry_index = Some(state.picker_state.selected);
                    }
                }
                InputOutcome::Action(Action::ExecuteHooksAction(hooks_action))
            }
            ButtonAction::SetupSelectedMcpServer => {
                if let Some(ref mut state) = self.extensions_modal {
                    state.modal_message = None;
                    if let TabDataState::Loaded(ref servers) = state.mcps_data
                        && let Some(idx) = state.selected_data_index()
                        && let Some(server) = servers.get(idx)
                        && server.setup_required
                        && let Some(form) =
                            crate::views::extensions_modal::McpSetupFormState::new(server)
                    {
                        state.mcp_setup = Some(form);
                        state.picker_state.search_active = false;
                        return InputOutcome::Changed;
                    }
                }
                InputOutcome::Changed
            }
            ButtonAction::ReloadSkills => {
                if let Some(ref mut state) = self.extensions_modal {
                    state.skills_data = crate::views::extensions_modal::TabDataState::Loading;
                }
                InputOutcome::Action(Action::ReloadSkills)
            }
            ButtonAction::RefreshMcpList => InputOutcome::Action(Action::RefreshMcpList),
            ButtonAction::ToggleSelectedMcpServer => {
                let prompt = self.extensions_modal.as_ref().and_then(|state| {
                    use crate::views::extensions_modal::{
                        EffectiveProvenance, TabDataState, ToggleScopeAction,
                    };
                    let TabDataState::Loaded(ref servers) = state.mcps_data else {
                        return None;
                    };
                    if let Some((si, ti)) = state.selected_mcp_tool() {
                        let server = servers.get(si)?;
                        let tool = server.tools.get(ti)?;
                        let next_enabled = !tool.enabled;
                        let verb = if next_enabled { "Enable" } else { "Disable" };
                        let msg = format!(
                            "{verb} MCP tool \"{}/{}\"?\nChoose scope: this session only (memory) or global (save to config).",
                            server.name, tool.name
                        );
                        return Some((
                            msg,
                            ToggleScopeAction::McpTool {
                                server_name: server.name.clone(),
                                tool_name: tool.name.clone(),
                                enabled: next_enabled,
                            },
                            tool.provenance == EffectiveProvenance::SessionOverride,
                        ));
                    }
                    let idx = state.selected_data_index()?;
                    let server = servers.get(idx)?;
                    let next_enabled = !server.enabled;
                    let verb = if next_enabled { "Enable" } else { "Disable" };
                    let msg = format!(
                        "{verb} MCP server \"{}\"?\nChoose scope: this session only (memory) or global (save to config).",
                        server.name
                    );
                    Some((
                        msg,
                        ToggleScopeAction::McpServer {
                            server_name: server.name.clone(),
                            enabled: next_enabled,
                        },
                        server.provenance == EffectiveProvenance::SessionOverride,
                    ))
                });
                if let Some((message, action, has_session_override)) = prompt {
                    return self.prompt_extensions_toggle_scope(
                        message,
                        action,
                        has_session_override,
                    );
                }
                InputOutcome::Changed
            }
            ButtonAction::AddMcpServer { name, config } => {
                if let Some(ref mut state) = self.extensions_modal {
                    state.pending_action = Some("adding...".into());
                }
                InputOutcome::Action(Action::UpsertMcpServer { name, config })
            }
            ButtonAction::RemoveSelectedMcpServer => {
                let resolved = self.extensions_modal.as_ref().and_then(|state| {
                    use crate::views::extensions_modal::TabDataState;
                    use crate::views::mcps_modal::is_removable;
                    let TabDataState::Loaded(ref servers) = state.mcps_data else {
                        return None;
                    };
                    let idx = state.selected_data_index()?;
                    let server = servers.get(idx)?;
                    if is_removable(server) {
                        Some(Ok(server.name.clone()))
                    } else {
                        Some(Err(server.name.clone()))
                    }
                });
                match resolved {
                    Some(Err(name)) => {
                        if let Some(ref mut s) = self.extensions_modal {
                            s.modal_message =
                                Some(crate::views::extensions_modal::ModalMessage::Error(
                                    format!("Cannot remove managed server '{name}'"),
                                ));
                        }
                        InputOutcome::Changed
                    }
                    Some(Ok(server_name)) => self.prompt_extensions_confirm(
                        format!("Remove MCP server \"{server_name}\"?"),
                        crate::views::extensions_modal::ConfirmationAction::DeleteMcpServer {
                            server_name,
                        },
                    ),
                    None => InputOutcome::Changed,
                }
            }
            ButtonAction::RemoveSelectedHook => {
                if let Some(ref state) = self.extensions_modal {
                    use crate::views::extensions_modal::TabDataState;
                    if let TabDataState::Loaded(ref data) = state.hooks_data {
                        let source_path = state
                            .selected_group_key()
                            .map(str::to_owned)
                            .or_else(|| {
                                state
                                    .selected_data_index()
                                    .and_then(|idx| data.hooks.get(idx))
                                    .map(|hook| hook.source_dir.clone())
                            });
                        if let Some(path) = source_path {
                            let (label, _) =
                                crate::views::extensions_modal::derive_source_label(&path);
                            return self.prompt_extensions_confirm(
                                format!("Remove hook source \"{label}\"?"),
                                crate::views::extensions_modal::ConfirmationAction::Hooks(
                                    grow_runtime::types::HooksAction::Remove { path },
                                ),
                            );
                        }
                    }
                }
                InputOutcome::Changed
            }
            ButtonAction::ToggleSelectedHook => {
                let prompt = self.extensions_modal.as_ref().and_then(|state| {
                    use crate::views::extensions_modal::{
                        EffectiveProvenance, TabDataState, ToggleScopeAction,
                    };
                    let TabDataState::Loaded(ref data) = state.hooks_data else {
                        return None;
                    };

                    // Group header row (both collapsed and expanded) toggles every hook in that source.
                    let group_source: Option<&str> = state.selected_group_key().or_else(|| {
                        let idx = state.selected_data_index()?;
                        let hook = data.hooks.get(idx)?;
                        state
                            .hooks_collapsed_groups
                            .contains(&hook.source_dir)
                            .then_some(hook.source_dir.as_str())
                    });
                    if let Some(source) = group_source {
                        let group_hooks: Vec<&grow_runtime::types::HookInfo> = data
                            .hooks
                            .iter()
                            .filter(|h| h.source_dir == source)
                            .collect();
                        if group_hooks.is_empty() {
                            return None;
                        }
                        let any_enabled = group_hooks.iter().any(|h| !h.disabled);
                        let hook_names: Vec<String> =
                            group_hooks.iter().map(|h| h.name.clone()).collect();
                        let (label, _) =
                            crate::views::extensions_modal::derive_source_label(source);
                        let verb = if any_enabled { "Disable" } else { "Enable" };
                        return Some((
                            format!(
                                "{verb} {} hooks in \"{label}\"?\nChoose scope: this session only (memory) or global (save to config).",
                                hook_names.len()
                            ),
                            ToggleScopeAction::HooksSource {
                                hook_names,
                                disable: any_enabled,
                            },
                            false,
                        ));
                    }

                    let idx = state.selected_data_index()?;
                    let hook = data.hooks.get(idx)?;
                    let next_enabled = hook.disabled;
                    let verb = if next_enabled { "Enable" } else { "Disable" };
                    Some((
                        format!(
                            "{verb} hook \"{}\"?\nChoose scope: this session only (memory) or global (save to config).",
                            hook.name
                        ),
                        ToggleScopeAction::Hook {
                            hook_name: hook.name.clone(),
                            enabled: next_enabled,
                        },
                        hook.provenance == EffectiveProvenance::SessionOverride,
                    ))
                });
                if let Some((message, action, has_session_override)) = prompt {
                    return self.prompt_extensions_toggle_scope(
                        message,
                        action,
                        has_session_override,
                    );
                }
                InputOutcome::Changed
            }
            ButtonAction::ToggleSelectedSkill => {
                let prompt = self.extensions_modal.as_ref().and_then(|state| {
                    use crate::views::extensions_modal::{
                        TabDataState, ToggleScopeAction, TriStateOverride,
                    };
                    let TabDataState::Loaded(ref skills) = state.skills_data else {
                        return None;
                    };
                    let idx = state.selected_data_index()?;
                    let skill = skills.get(idx)?;
                    let key = skill.dedup_key();
                    let next_enabled = !skill.enabled;
                    let verb = if next_enabled { "Enable" } else { "Disable" };
                    let has_session_override = state
                        .skills_session_overrides
                        .get(&key)
                        .or_else(|| state.skills_session_overrides.get(&skill.name))
                        .is_some_and(|st| *st != TriStateOverride::Inherit);
                    Some((
                        format!(
                            "{verb} skill \"{key}\"?\nChoose scope: this session only (memory) or global (save to config)."
                        ),
                        ToggleScopeAction::Skill {
                            skill_name: key,
                            enabled: next_enabled,
                        },
                        has_session_override,
                    ))
                });
                if let Some((message, action, has_session_override)) = prompt {
                    return self.prompt_extensions_toggle_scope(
                        message,
                        action,
                        has_session_override,
                    );
                }
                InputOutcome::Changed
            }
            ButtonAction::ToggleExpand => {
                if let Some(ref mut state) = self.extensions_modal {
                    use crate::views::extensions_modal::{ExtensionsTab, TabDataState};
                    match state.active_tab {
                        ExtensionsTab::Hooks => {
                            if let TabDataState::Loaded(ref data) = state.hooks_data {
                                let key = state
                                    .selected_group_key()
                                    .map(str::to_owned)
                                    .or_else(|| {
                                        state
                                            .selected_data_index()
                                            .and_then(|idx| data.hooks.get(idx))
                                            .map(|hook| hook.source_dir.clone())
                                    });
                                if let Some(key) = key
                                    && !state.hooks_collapsed_groups.remove(&key)
                                {
                                    state.hooks_collapsed_groups.insert(key);
                                }
                            }
                        }
                        ExtensionsTab::McpServers => {
                            let sel = state.picker_state.selected;
                            if let Some(gk) = state
                                .entry_group_keys
                                .get(sel)
                                .and_then(|k| k.as_ref())
                                .map(|s| s.as_str())
                            {
                                if gk.starts_with("mcp-section:") {
                                    if !state.mcps_collapsed_sections.remove(gk) {
                                        state.mcps_collapsed_sections.insert(gk.to_string());
                                    }
                                } else if let Some(si) =
                                    crate::views::extensions_modal::parse_mcp_tools_server_index(gk)
                                {
                                    if state.mcps_tools_expanded.contains(&si) {
                                        state.mcps_tools_expanded.remove(&si);
                                    } else {
                                        state.mcps_tools_expanded.insert(si);
                                    }
                                }
                            }
                        }
                        ExtensionsTab::Skills => {}
                    }
                }
                InputOutcome::Changed
            }
            ButtonAction::CycleFilter => {
                if let Some(ref mut state) = self.extensions_modal {
                    use crate::views::extensions_modal::{ExtensionsTab, TabDataState};
                    match state.active_tab {
                        ExtensionsTab::McpServers => {
                            state.mcps_filter = state.mcps_filter.next();
                            state.picker_state.selected = 0;
                        }
                        ExtensionsTab::Hooks => {
                            let new_filter = state.hooks_filter.next();
                            state.hooks_filter = new_filter;
                            if let TabDataState::Loaded(ref data) = state.hooks_data {
                                state.picker_state.selected = data
                                    .hooks
                                    .iter()
                                    .position(|h| {
                                        crate::views::extensions_modal::fuzzy_matches_hook(
                                            h,
                                            state.picker_state.query(),
                                        ) && new_filter.matches(!h.disabled)
                                    })
                                    .unwrap_or(0);
                            }
                        }
                        ExtensionsTab::Skills => {
                            state.skills_filter = state.skills_filter.next();
                            state.picker_state.selected = 0;
                        }
                    }
                }
                InputOutcome::Changed
            }
            ButtonAction::StartInput {
                command_prefix,
                fields,
            } => {
                if let Some(ref mut state) = self.extensions_modal {
                    state.modal_message = None;
                    state.input = Some(ModalInput::from_specs(command_prefix, fields));
                }
                InputOutcome::Changed
            }
        }
    }

    fn prompt_extensions_confirm(
        &mut self,
        message: String,
        action: crate::views::extensions_modal::ConfirmationAction,
    ) -> InputOutcome {
        if let Some(ref mut state) = self.extensions_modal {
            let pending_entry_index = Some(state.picker_state.selected);
            state.modal_message =
                Some(crate::views::extensions_modal::ModalMessage::Confirmation {
                    message,
                    action,
                    pending_entry_index,
                });
            state.pending_action = None;
            state.pending_entry_index = None;
            state.picker_state.link_band = None;
        }
        InputOutcome::Changed
    }

    fn confirm_extensions_modal_action(
        &mut self,
        action: crate::views::extensions_modal::ConfirmationAction,
        pending_entry_index: Option<usize>,
    ) -> InputOutcome {
        use crate::views::extensions_modal::{ButtonAction, ConfirmationAction};

        let outcome = match action {
            ConfirmationAction::Hooks(hooks_action) => {
                self.execute_modal_button_action(ButtonAction::HooksAction(hooks_action))
            }
            ConfirmationAction::DeleteMcpServer { server_name } => {
                if let Some(ref mut s) = self.extensions_modal {
                    s.pending_action = Some("removing...".into());
                }
                InputOutcome::Action(Action::DeleteMcpServer { server_name })
            }
        };
        if let Some(ref mut state) = self.extensions_modal {
            state.pending_entry_index = pending_entry_index;
        }
        outcome
    }

    fn prompt_extensions_toggle_scope(
        &mut self,
        message: String,
        action: crate::views::extensions_modal::ToggleScopeAction,
        has_session_override: bool,
    ) -> InputOutcome {
        if let Some(ref mut state) = self.extensions_modal {
            let pending_entry_index = Some(state.picker_state.selected);
            state.modal_message = Some(crate::views::extensions_modal::ModalMessage::ToggleScope {
                message,
                action,
                pending_entry_index,
                has_session_override,
            });
            state.pending_action = None;
            state.pending_entry_index = None;
            state.picker_state.link_band = None;
        }
        InputOutcome::Changed
    }

    fn apply_extensions_toggle_scope(
        &mut self,
        action: crate::views::extensions_modal::ToggleScopeAction,
        scope: grow_runtime::OverrideScopeKind,
        pending_entry_index: Option<usize>,
    ) -> InputOutcome {
        use crate::views::extensions_modal::ToggleScopeAction;
        let outcome = match action {
            ToggleScopeAction::McpServer {
                server_name,
                enabled,
            } => {
                if let Some(ref mut s) = self.extensions_modal {
                    s.pending_action = Some(if enabled { "enabling..." } else { "disabling..." }.into());
                }
                InputOutcome::Action(Action::ToggleMcpServer {
                    server_name,
                    enabled,
                    scope,
                })
            }
            ToggleScopeAction::McpTool {
                server_name,
                tool_name,
                enabled,
            } => {
                if let Some(ref mut s) = self.extensions_modal {
                    s.pending_action = Some(if enabled { "enabling..." } else { "disabling..." }.into());
                }
                InputOutcome::Action(Action::ToggleMcpTool {
                    server_name,
                    tool_name,
                    enabled,
                    scope,
                })
            }
            ToggleScopeAction::Skill {
                skill_name,
                enabled,
            } => {
                if let Some(ref mut s) = self.extensions_modal {
                    s.pending_action = Some("toggling...".into());
                }
                InputOutcome::Action(Action::ToggleSkill {
                    skill_name,
                    enabled,
                    scope,
                })
            }
            ToggleScopeAction::Hook { hook_name, enabled } => {
                if let Some(ref mut s) = self.extensions_modal {
                    s.pending_action = Some("Processing...".into());
                }
                let hooks_action = if enabled {
                    grow_runtime::types::HooksAction::Enable { hook_name }
                } else {
                    grow_runtime::types::HooksAction::Disable { hook_name }
                };
                InputOutcome::Action(Action::ExecuteHooksActionScoped {
                    action: hooks_action,
                    scope,
                })
            }
            ToggleScopeAction::HooksSource {
                hook_names,
                disable,
            } => {
                if let Some(ref mut s) = self.extensions_modal {
                    s.pending_action = Some("Processing...".into());
                }
                InputOutcome::Action(Action::ExecuteHooksActionScoped {
                    action: grow_runtime::types::HooksAction::ToggleSource {
                        hook_names,
                        disable,
                    },
                    scope,
                })
            }
        };
        if let Some(ref mut state) = self.extensions_modal {
            state.pending_entry_index = pending_entry_index;
        }
        outcome
    }

    fn reset_extensions_toggle_override(
        &mut self,
        action: crate::views::extensions_modal::ToggleScopeAction,
        pending_entry_index: Option<usize>,
    ) -> InputOutcome {
        use crate::views::extensions_modal::ToggleScopeAction;
        if let Some(ref mut s) = self.extensions_modal {
            s.pending_action = Some("resetting...".into());
            s.pending_entry_index = pending_entry_index;
        }
        match action {
            ToggleScopeAction::McpServer { server_name, .. } => {
                InputOutcome::Action(Action::ResetMcpServerOverride { server_name })
            }
            ToggleScopeAction::McpTool {
                server_name,
                tool_name,
                ..
            } => InputOutcome::Action(Action::ResetMcpToolOverride {
                server_name,
                tool_name,
            }),
            ToggleScopeAction::Skill { skill_name, .. } => {
                InputOutcome::Action(Action::ResetSkillOverride { skill_name })
            }
            ToggleScopeAction::Hook { hook_name, .. } => {
                InputOutcome::Action(Action::ResetHookOverride { hook_name })
            }
            ToggleScopeAction::HooksSource { .. } => InputOutcome::Changed,
        }
    }
}

#[cfg(test)]
mod extensions_action_target_tests {
    use super::AgentView;
    use crate::views::extensions_modal::{
        ButtonAction, ExtensionsModalState, ExtensionsTab, TabDataState,
    };

    fn server_info(name: &str, enabled: bool) -> crate::views::mcps_modal::McpServerInfo {
        crate::views::mcps_modal::McpServerInfo {
            name: name.into(),
            display_name: None,
            status: crate::views::mcps_modal::McpServerDisplayStatus::Initializing,
            tool_count: 0,
            setup_required: false,
            setup: None,
            setup_values: std::collections::HashMap::new(),
            tools: Vec::new(),
            enabled,
            disk_enabled: enabled,
            provenance: grow_runtime::types::EffectiveProvenance::Disk,
            source: "local".into(),
            plugin_name: None,
        }
    }

    #[test]
    fn skills_toggle_dispatches_plugin_catalog_identity() {
        let mut agent = super::test_fixtures::make_agent();
        let mut modal = ExtensionsModalState::new(ExtensionsTab::Skills);
        modal.skills_data =
            TabDataState::Loaded(vec![tools::implementations::skills::types::SkillInfo {
                name: "shared".into(),
                plugin_name: Some("demo".into()),
                ..Default::default()
            }]);
        modal.entry_data_indices = vec![Some(0)];
        modal.entry_group_keys = vec![None];
        modal.picker_state.selected = 0;
        let (target, _) =
            AgentView::extensions_action_target(&modal, &ButtonAction::ToggleSelectedSkill);
        assert_eq!(target.as_deref(), Some("demo:shared"));
        agent.extensions_modal = Some(modal);
        // Space opens inline scope chooser; pressing 's' confirms session-memory scope.
        assert!(matches!(
            agent.execute_modal_button_action(ButtonAction::ToggleSelectedSkill),
            crate::app::root::InputOutcome::Changed
        ));
        match agent.handle_extensions_modal_key(&crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('s'),
            crossterm::event::KeyModifiers::NONE,
        )) {
            crate::app::root::InputOutcome::Action(crate::app::actions::Action::ToggleSkill {
                skill_name,
                enabled,
                scope,
            }) => {
                assert_eq!(skill_name, "demo:shared");
                assert!(!enabled);
                assert_eq!(scope, grow_runtime::OverrideScopeKind::Session);
            }
            other => panic!("expected scoped skill toggle, got {other:?}"),
        }
    }

    #[test]
    fn mcp_server_toggle_scope_chooser_handles_session_global_reset_and_cancel() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = |c: KeyCode| KeyEvent::new(c, KeyModifiers::NONE);

        let mut agent = super::test_fixtures::make_agent();
        let mut srv = server_info("github", false);
        srv.disk_enabled = true;
        srv.provenance = grow_runtime::types::EffectiveProvenance::SessionOverride;

        let mut modal = ExtensionsModalState::new(ExtensionsTab::McpServers);
        modal.mcps_data = TabDataState::Loaded(vec![srv]);
        modal.entry_data_indices = vec![Some(0)];
        modal.entry_group_keys = vec![Some("mcp-tools:0".into())];
        modal.picker_state.selected = 0;
        agent.extensions_modal = Some(modal);

        // 1. Space opens ToggleScope overlay with `has_session_override = true`.
        assert!(matches!(
            agent.execute_modal_button_action(ButtonAction::ToggleSelectedMcpServer),
            crate::app::root::InputOutcome::Changed
        ));
        assert!(matches!(
            agent.extensions_modal.as_ref().unwrap().modal_message,
            Some(crate::views::extensions_modal::ModalMessage::ToggleScope {
                has_session_override: true,
                ..
            })
        ));

        // 2. Pressing 'g' selects GlobalDisk.
        assert!(matches!(
            agent.handle_extensions_modal_key(&key(KeyCode::Char('g'))),
            crate::app::root::InputOutcome::Action(crate::app::actions::Action::ToggleMcpServer {
                ref server_name,
                enabled: true,
                scope: grow_runtime::OverrideScopeKind::GlobalDisk,
            }) if server_name == "github"
        ));
        agent.extensions_modal.as_mut().unwrap().pending_action = None;

        // 3. Re-open prompt and press 'r' -> resets session override back to global.
        agent.execute_modal_button_action(ButtonAction::ToggleSelectedMcpServer);
        assert!(matches!(
            agent.handle_extensions_modal_key(&key(KeyCode::Char('r'))),
            crate::app::root::InputOutcome::Action(
                crate::app::actions::Action::ResetMcpServerOverride { ref server_name }
            ) if server_name == "github"
        ));
        agent.extensions_modal.as_mut().unwrap().pending_action = None;

        // 4. Re-open prompt and press Esc -> cancels cleanly without emitting an Action.
        agent.execute_modal_button_action(ButtonAction::ToggleSelectedMcpServer);
        assert!(matches!(
            agent.handle_extensions_modal_key(&key(KeyCode::Esc)),
            crate::app::root::InputOutcome::Changed
        ));
        assert!(agent.extensions_modal.as_ref().unwrap().modal_message.is_none());
    }

    #[test]
    fn skills_toggle_resolves_name_and_resulting_state() {
        let skill = tools::implementations::skills::types::SkillInfo {
            name: "my-skill".into(),
            enabled: false,
            ..Default::default()
        };
        let mut modal = ExtensionsModalState::new(ExtensionsTab::Skills);
        modal.skills_data = TabDataState::Loaded(vec![skill]);
        modal.entry_data_indices = vec![Some(0)];
        modal.entry_group_keys = vec![None];
        modal.picker_state.selected = 0;

        let (target, enabled) =
            AgentView::extensions_action_target(&modal, &ButtonAction::ToggleSelectedSkill);
        assert_eq!(target.as_deref(), Some("my-skill"));
        assert_eq!(enabled, Some(true));
    }

    #[test]
    fn mcp_toggle_setup_remove_resolve_server_name() {
        let mut modal = ExtensionsModalState::new(ExtensionsTab::McpServers);
        modal.mcps_data = TabDataState::Loaded(vec![server_info("my-server", false)]);
        modal.entry_data_indices = vec![Some(0)];
        modal.entry_group_keys = vec![None];
        modal.picker_state.selected = 0;

        let (target, enabled) =
            AgentView::extensions_action_target(&modal, &ButtonAction::ToggleSelectedMcpServer);
        assert_eq!(target.as_deref(), Some("my-server"));
        assert_eq!(enabled, Some(true));

        let (target, enabled) =
            AgentView::extensions_action_target(&modal, &ButtonAction::SetupSelectedMcpServer);
        assert_eq!(target.as_deref(), Some("my-server"));
        assert_eq!(enabled, None);

        let (target, enabled) =
            AgentView::extensions_action_target(&modal, &ButtonAction::RemoveSelectedMcpServer);
        assert_eq!(target.as_deref(), Some("my-server"));
        assert_eq!(enabled, None);
    }

    fn hook_info(name: &str, source_dir: &str, disabled: bool) -> grow_runtime::types::HookInfo {
        grow_runtime::types::HookInfo {
            name: name.into(),
            event: grow_runtime::types::HookEvent::PreToolUse,
            handler_type: grow_runtime::types::HookHandlerType::Command,
            matcher: None,
            command: None,
            url: None,
            timeout_ms: 0,
            source_dir: source_dir.into(),
            disabled,
            disk_disabled: disabled,
            provenance: grow_runtime::types::EffectiveProvenance::Disk,
        }
    }

    fn hooks_modal(hooks: Vec<grow_runtime::types::HookInfo>) -> ExtensionsModalState {
        let mut modal = ExtensionsModalState::new(ExtensionsTab::Hooks);
        modal.hooks_data = TabDataState::Loaded(grow_runtime::types::HooksListResponse {
            hooks,
            project_trusted: true,
            load_errors: Vec::new(),
        });
        modal.entry_data_indices = vec![Some(0)];
        modal.entry_group_keys = vec![None];
        modal.picker_state.selected = 0;
        modal
    }

    #[test]
    fn hook_toggle_resolves_single_hook_when_group_expanded() {
        let modal = hooks_modal(vec![
            hook_info("src/hook-a", "/tmp/hooks", true),
            hook_info("src/hook-b", "/tmp/hooks", false),
        ]);

        let (target, enabled) =
            AgentView::extensions_action_target(&modal, &ButtonAction::ToggleSelectedHook);
        assert_eq!(target.as_deref(), Some("src/hook-a"));
        assert_eq!(enabled, Some(true));

        let (target, enabled) =
            AgentView::extensions_action_target(&modal, &ButtonAction::RemoveSelectedHook);
        assert_eq!(target.as_deref(), Some("src/hook-a"));
        assert_eq!(enabled, None);
    }

    #[test]
    fn hook_toggle_resolves_group_state_when_group_collapsed() {
        let mut modal = hooks_modal(vec![
            hook_info("src/hook-a", "/tmp/hooks", true),
            hook_info("src/hook-b", "/tmp/hooks", false),
        ]);
        modal.hooks_collapsed_groups.insert("/tmp/hooks".into());

        let (target, enabled) =
            AgentView::extensions_action_target(&modal, &ButtonAction::ToggleSelectedHook);
        let expected_label = crate::views::extensions_modal::derive_source_label("/tmp/hooks").0;
        assert_eq!(target.as_deref(), Some(expected_label.as_str()));
        assert_eq!(enabled, Some(false));
    }

    #[test]
    fn hooks_group_header_behaves_symmetrically_when_collapsed_and_expanded() {
        for collapsed in [true, false] {
            let mut agent = super::test_fixtures::make_agent();
            let mut modal = ExtensionsModalState::new(ExtensionsTab::Hooks);
            modal.hooks_data = TabDataState::Loaded(grow_runtime::types::HooksListResponse {
                hooks: vec![
                    hook_info("src/hook-a", "/tmp/hooks", true),
                    hook_info("src/hook-b", "/tmp/hooks", false),
                ],
                project_trusted: true,
                load_errors: Vec::new(),
            });
            // Rendered group header row: group key present, data index None.
            modal.entry_data_indices = vec![None];
            modal.entry_group_keys = vec![Some("/tmp/hooks".into())];
            modal.picker_state.selected = 0;
            if collapsed {
                modal.hooks_collapsed_groups.insert("/tmp/hooks".into());
            }

            // Space opens HooksSource scope chooser in BOTH collapsed & expanded states.
            agent.extensions_modal = Some(modal);
            assert!(matches!(
                agent.execute_modal_button_action(ButtonAction::ToggleSelectedHook),
                crate::app::root::InputOutcome::Changed
            ));
            assert!(
                matches!(
                    agent.extensions_modal.as_ref().unwrap().modal_message,
                    Some(crate::views::extensions_modal::ModalMessage::ToggleScope {
                        action: crate::views::extensions_modal::ToggleScopeAction::HooksSource {
                            disable: true,
                            ref hook_names,
                        },
                        ..
                    }) if hook_names.len() == 2
                ),
                "Space on group header must open HooksSource toggle chooser when collapsed={collapsed}"
            );

            // Clear modal message and verify `x` removes the hook source symmetrically.
            agent.extensions_modal.as_mut().unwrap().modal_message = None;
            assert!(matches!(
                agent.execute_modal_button_action(ButtonAction::RemoveSelectedHook),
                crate::app::root::InputOutcome::Changed
            ));
            assert!(
                matches!(
                    agent.extensions_modal.as_ref().unwrap().modal_message,
                    Some(crate::views::extensions_modal::ModalMessage::Confirmation {
                        action: crate::views::extensions_modal::ConfirmationAction::Hooks(
                            grow_runtime::types::HooksAction::Remove { ref path }
                        ),
                        ..
                    }) if path == "/tmp/hooks"
                ),
                "x on group header must prompt Remove when collapsed={collapsed}"
            );

            // Clear modal message and verify ToggleExpand flips collapsed state symmetrically.
            agent.extensions_modal.as_mut().unwrap().modal_message = None;
            agent.execute_modal_button_action(ButtonAction::ToggleExpand);
            assert_eq!(
                agent
                    .extensions_modal
                    .as_ref()
                    .unwrap()
                    .hooks_collapsed_groups
                    .contains("/tmp/hooks"),
                !collapsed,
                "ToggleExpand on group header must flip collapsed={collapsed}"
            );
        }
    }

    #[test]
    fn mcp_tool_row_with_stale_indices_yields_no_target() {
        let mut modal = ExtensionsModalState::new(ExtensionsTab::McpServers);
        modal.mcps_data = TabDataState::Loaded(vec![server_info("my-server", true)]);
        modal.entry_data_indices = vec![Some(0), Some(0)];
        modal.entry_group_keys = vec![Some("mcp-tools:0".into()), None];
        modal.mcps_tools_expanded.insert(0);
        modal.picker_state.selected = 1;
        assert!(modal.selected_mcp_tool().is_some());

        let (target, enabled) =
            AgentView::extensions_action_target(&modal, &ButtonAction::ToggleSelectedMcpServer);
        assert_eq!(target, None);
        assert_eq!(enabled, None);
    }

    #[test]
    fn loading_data_yields_no_target() {
        let modal = ExtensionsModalState::new(ExtensionsTab::Hooks);
        for action in [
            ButtonAction::ToggleSelectedHook,
            ButtonAction::ToggleSelectedSkill,
            ButtonAction::ToggleSelectedMcpServer,
            ButtonAction::HooksAction(grow_runtime::types::HooksAction::Reload),
        ] {
            let (target, enabled) = AgentView::extensions_action_target(&modal, &action);
            assert_eq!(target, None, "{action:?}");
            assert_eq!(enabled, None, "{action:?}");
        }
    }
}

#[cfg(test)]
mod extensions_modal_search_key_tests {
    use crate::app::root::InputOutcome;
    use crate::views::extensions_modal::{ExtensionsModalState, ExtensionsTab};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn shift_key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::SHIFT)
    }

    #[test]
    fn esc_on_empty_search_exits_search_keeps_modal_open() {
        let mut agent = super::test_fixtures::make_agent();
        agent.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::Hooks));

        let outcome = agent.handle_extensions_modal_key(&key(KeyCode::Char('/')));
        assert!(matches!(outcome, InputOutcome::Changed));
        assert!(
            agent
                .extensions_modal
                .as_ref()
                .unwrap()
                .picker_state
                .search_active,
            "`/` should activate search"
        );

        let outcome = agent.handle_extensions_modal_key(&key(KeyCode::Esc));
        assert!(matches!(outcome, InputOutcome::Changed));
        let state = agent
            .extensions_modal
            .as_ref()
            .expect("Esc on an empty search must not close the modal");
        assert!(
            !state.picker_state.search_active,
            "Esc should deactivate search"
        );
        assert!(state.picker_state.query().is_empty());
    }

    #[test]
    fn esc_after_canceling_empty_search_closes_modal() {
        let mut agent = super::test_fixtures::make_agent();
        agent.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::Hooks));

        agent.handle_extensions_modal_key(&key(KeyCode::Char('/')));
        agent.handle_extensions_modal_key(&key(KeyCode::Esc));
        assert!(agent.extensions_modal.is_some(), "first Esc cancels search");

        agent.handle_extensions_modal_key(&key(KeyCode::Esc));
        assert!(
            agent.extensions_modal.is_none(),
            "Esc with search inactive and empty query closes the modal"
        );
    }

    #[test]
    fn esc_without_search_closes_modal_immediately() {
        let mut agent = super::test_fixtures::make_agent();
        agent.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::Hooks));

        let outcome = agent.handle_extensions_modal_key(&key(KeyCode::Esc));
        assert!(matches!(outcome, InputOutcome::Changed));
        assert!(agent.extensions_modal.is_none());
    }

    #[test]
    fn esc_with_typed_query_exits_search_keeps_modal_open() {
        crate::appearance::cache::set_vim_mode(false);
        let mut agent = super::test_fixtures::make_agent();
        agent.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::Hooks));

        agent.handle_extensions_modal_key(&key(KeyCode::Char('/')));
        agent.handle_extensions_modal_key(&key(KeyCode::Char('a')));
        {
            let state = agent.extensions_modal.as_ref().unwrap();
            assert!(state.picker_state.search_active);
            assert_eq!(state.picker_state.query(), "a");
        }

        agent.handle_extensions_modal_key(&key(KeyCode::Esc));
        {
            let state = agent
                .extensions_modal
                .as_ref()
                .expect("modal stays open while a query is present");
            assert!(!state.picker_state.search_active);
            assert_eq!(state.picker_state.query(), "a");
        }

        agent.handle_extensions_modal_key(&key(KeyCode::Esc));
        {
            let state = agent
                .extensions_modal
                .as_ref()
                .expect("clearing the retained query keeps the modal open");
            assert!(!state.picker_state.search_active);
            assert!(state.picker_state.query().is_empty());
        }

        agent.handle_extensions_modal_key(&key(KeyCode::Esc));
        assert!(
            agent.extensions_modal.is_none(),
            "Esc with no search and no query closes the modal"
        );
    }

    #[test]
    fn tab_during_active_search_switches_tab_and_keeps_query() {
        let mut agent = super::test_fixtures::make_agent();
        agent.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::Skills));

        agent.handle_extensions_modal_key(&key(KeyCode::Char('/')));
        agent.handle_extensions_modal_key(&key(KeyCode::Char('g')));

        let outcome = agent.handle_extensions_modal_key(&key(KeyCode::Tab));
        assert!(matches!(outcome, InputOutcome::Changed));
        let state = agent
            .extensions_modal
            .as_ref()
            .expect("Tab during search keeps the modal open");
        assert_eq!(state.active_tab, ExtensionsTab::McpServers);
        assert!(
            state.picker_state.search_active,
            "search stays active across a tab switch"
        );
        assert_eq!(
            state.picker_state.query(),
            "g",
            "the query carries over to the new tab"
        );
    }

    #[test]
    fn back_tab_during_active_search_switches_to_previous_tab() {
        let mut agent = super::test_fixtures::make_agent();
        agent.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::Skills));

        agent.handle_extensions_modal_key(&key(KeyCode::Char('/')));
        agent.handle_extensions_modal_key(&key(KeyCode::Char('g')));

        agent.handle_extensions_modal_key(&key(KeyCode::BackTab));
        let state = agent.extensions_modal.as_ref().unwrap();
        assert_eq!(state.active_tab, ExtensionsTab::Hooks);
        assert!(state.picker_state.search_active);
        assert_eq!(state.picker_state.query(), "g");
    }

    #[test]
    fn shift_tab_during_active_search_switches_to_previous_tab() {
        let mut agent = super::test_fixtures::make_agent();
        agent.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::Skills));

        agent.handle_extensions_modal_key(&key(KeyCode::Char('/')));
        agent.handle_extensions_modal_key(&key(KeyCode::Char('g')));

        agent.handle_extensions_modal_key(&shift_key(KeyCode::Tab));
        let state = agent.extensions_modal.as_ref().unwrap();
        assert_eq!(state.active_tab, ExtensionsTab::Hooks);
        assert!(state.picker_state.search_active);
        assert_eq!(state.picker_state.query(), "g");
    }

    #[test]
    fn tab_during_search_wraps_around_tabs() {
        let mut agent = super::test_fixtures::make_agent();
        agent.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::McpServers));

        agent.handle_extensions_modal_key(&key(KeyCode::Char('/')));
        agent.handle_extensions_modal_key(&key(KeyCode::Tab));
        let state = agent.extensions_modal.as_ref().unwrap();
        assert_eq!(state.active_tab, ExtensionsTab::Hooks);
        assert!(state.picker_state.search_active);
    }
}

#[cfg(test)]
mod editor_paste_routing_tests {
    use super::test_fixtures::make_agent;
    use crate::actions::ActionRegistry;
    use crate::views::extensions_modal::{
        ExtensionsModalState, ExtensionsTab, FieldSpec, ModalInput,
    };
    use crossterm::event::Event;

    #[test]
    fn extensions_paste_only_into_active_form() {
        let mut effects = Vec::new();
        let registry = ActionRegistry::defaults();
        let mut agent = make_agent();
        agent.prompt.set_text("hidden prompt");

        let mut extensions = ExtensionsModalState::new(ExtensionsTab::McpServers);
        extensions.input = Some(ModalInput::from_specs(
            "mcp add".to_owned(),
            vec![FieldSpec {
                label: "URL".to_owned(),
                required: true,
                placeholder: None,
            }],
        ));
        agent.extensions_modal = Some(extensions);
        let _ = agent.handle_input(
            &Event::Paste("https://example.test\r\n".to_owned()),
            &registry,
            &mut effects,
        );
        assert_eq!(
            agent
                .extensions_modal
                .as_ref()
                .and_then(|state| state.input.as_ref())
                .and_then(|input| input.field(0))
                .map(|field| field.text()),
            Some("https://example.test")
        );
        assert_eq!(agent.prompt.text(), "hidden prompt");
    }
}

#[cfg(test)]
mod extensions_modal_confirmation_tests {
    use crate::app::actions::Action;
    use crate::app::root::InputOutcome;
    use crate::views::extensions_modal::{
        ButtonAction, ConfirmationAction, ExtensionsModalState, ExtensionsTab, ModalMessage,
        TabDataState,
    };
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn server_info(name: &str) -> crate::views::mcps_modal::McpServerInfo {
        crate::views::mcps_modal::McpServerInfo {
            name: name.into(),
            display_name: None,
            status: crate::views::mcps_modal::McpServerDisplayStatus::Initializing,
            tool_count: 0,
            setup_required: false,
            setup: None,
            setup_values: std::collections::HashMap::new(),
            tools: Vec::new(),
            enabled: true,
            disk_enabled: true,
            provenance: grow_runtime::types::EffectiveProvenance::Disk,
            source: "local".into(),
            plugin_name: None,
        }
    }

    fn hook_info(name: &str, source_dir: &str) -> grow_runtime::types::HookInfo {
        grow_runtime::types::HookInfo {
            name: name.into(),
            event: grow_runtime::types::HookEvent::PreToolUse,
            handler_type: grow_runtime::types::HookHandlerType::Command,
            matcher: None,
            command: None,
            url: None,
            timeout_ms: 0,
            source_dir: source_dir.into(),
            disabled: false,
            disk_disabled: false,
            provenance: grow_runtime::types::EffectiveProvenance::Disk,
        }
    }

    fn assert_prompt(
        state: &ExtensionsModalState,
        message_sub: &str,
        expected: &ConfirmationAction,
        row: usize,
    ) {
        match &state.modal_message {
            Some(ModalMessage::Confirmation {
                message,
                action,
                pending_entry_index,
            }) => {
                assert!(
                    message.contains(message_sub),
                    "message {message:?} missing {message_sub:?}"
                );
                assert_eq!(action, expected);
                assert_eq!(*pending_entry_index, Some(row));
            }
            other => panic!("expected Confirmation, got {other:?}"),
        }
        assert!(state.pending_action.is_none());
        assert!(state.pending_entry_index.is_none());
    }

    fn assert_no_action(outcome: InputOutcome) {
        assert!(
            matches!(outcome, InputOutcome::Changed | InputOutcome::Unchanged),
            "expected no dispatch, got {outcome:?}"
        );
    }

    struct PromptCase {
        modal: ExtensionsModalState,
        button: ButtonAction,
        message_sub: String,
        expected: ConfirmationAction,
        row: usize,
    }

    fn all_prompt_cases() -> Vec<PromptCase> {
        let mut mcp = ExtensionsModalState::new(ExtensionsTab::McpServers);
        mcp.mcps_data = TabDataState::Loaded(vec![server_info("alpha"), server_info("beta")]);
        mcp.entry_data_indices = vec![Some(0), Some(1)];
        mcp.entry_group_keys = vec![None, None];
        mcp.picker_state.selected = 0;

        let source = "/tmp/my-hooks-dir";
        let mut hooks = ExtensionsModalState::new(ExtensionsTab::Hooks);
        hooks.hooks_data = TabDataState::Loaded(grow_runtime::types::HooksListResponse {
            hooks: vec![hook_info("hook-a", source)],
            project_trusted: true,
            load_errors: Vec::new(),
        });
        hooks.entry_data_indices = vec![Some(0)];
        hooks.entry_group_keys = vec![None];
        hooks.picker_state.selected = 0;
        let hook_label = crate::views::extensions_modal::derive_source_label(source).0;

        vec![
            PromptCase {
                modal: mcp,
                button: ButtonAction::RemoveSelectedMcpServer,
                message_sub: "Remove MCP server \"alpha\"?".into(),
                expected: ConfirmationAction::DeleteMcpServer {
                    server_name: "alpha".into(),
                },
                row: 0,
            },
            PromptCase {
                modal: hooks,
                button: ButtonAction::RemoveSelectedHook,
                message_sub: format!("Remove hook source \"{hook_label}\"?"),
                expected: ConfirmationAction::Hooks(grow_runtime::types::HooksAction::Remove {
                    path: source.into(),
                }),
                row: 0,
            },
        ]
    }

    #[test]
    fn all_destructive_actions_prompt_without_dispatching() {
        for case in all_prompt_cases() {
            let mut agent = super::test_fixtures::make_agent();
            agent.extensions_modal = Some(case.modal);
            let outcome = agent.execute_modal_button_action(case.button);
            assert_no_action(outcome);
            assert_prompt(
                agent.extensions_modal.as_ref().unwrap(),
                &case.message_sub,
                &case.expected,
                case.row,
            );
        }
    }

    #[test]
    fn y_dispatches_captured_target_after_selection_moves() {
        let mut agent = super::test_fixtures::make_agent();
        let mut modal = ExtensionsModalState::new(ExtensionsTab::McpServers);
        modal.mcps_data = TabDataState::Loaded(vec![server_info("alpha"), server_info("beta")]);
        modal.entry_data_indices = vec![Some(0), Some(1)];
        modal.entry_group_keys = vec![None, None];
        modal.picker_state.selected = 0;
        agent.extensions_modal = Some(modal);

        assert_no_action(agent.execute_modal_button_action(ButtonAction::RemoveSelectedMcpServer));
        agent
            .extensions_modal
            .as_mut()
            .unwrap()
            .picker_state
            .selected = 1;

        match agent.handle_extensions_modal_key(&key(KeyCode::Char('y'))) {
            InputOutcome::Action(Action::DeleteMcpServer { server_name }) => {
                assert_eq!(server_name, "alpha");
            }
            other => panic!("expected DeleteMcpServer alpha, got {other:?}"),
        }
        let state = agent.extensions_modal.as_ref().unwrap();
        assert_eq!(state.pending_action.as_deref(), Some("removing..."));
        assert_eq!(state.pending_entry_index, Some(0));
        assert!(state.modal_message.is_none());
    }

    #[test]
    fn cancel_keys_dismiss_without_dispatch() {
        let mut agent = super::test_fixtures::make_agent();
        let mut modal = ExtensionsModalState::new(ExtensionsTab::McpServers);
        modal.mcps_data = TabDataState::Loaded(vec![server_info("alpha")]);
        modal.entry_data_indices = vec![Some(0)];
        modal.entry_group_keys = vec![None];
        modal.picker_state.selected = 0;
        agent.extensions_modal = Some(modal);

        for code in [KeyCode::Esc, KeyCode::Char('n'), KeyCode::Char('Y')] {
            agent.execute_modal_button_action(ButtonAction::RemoveSelectedMcpServer);
            assert!(
                agent
                    .extensions_modal
                    .as_ref()
                    .unwrap()
                    .modal_message
                    .is_some()
            );
            assert_no_action(agent.handle_extensions_modal_key(&key(code)));
            assert!(
                agent
                    .extensions_modal
                    .as_ref()
                    .unwrap()
                    .modal_message
                    .is_none(),
                "key {code:?} must dismiss confirmation"
            );
        }
    }
}
