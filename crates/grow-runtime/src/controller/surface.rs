//! Live configuration hot-reload, MCP/hooks/skills surface management, tool overrides, and session limits.

use super::*;

impl RuntimeController {
    /// Compute the process-wide `McpPool` configs across all open sessions: an MCP server stays
    /// connected if ANY open session resolves it as enabled (or disk config enables it when no
    /// sessions are open). Individual sessions enforce their own visibility via Solaris
    /// branch-scoped `OverrideScope::Session` group overrides.
    pub(super) async fn effective_mcp_configs_for_pool(
        &self,
        disk_servers: &IndexMap<String, config_types::McpServerConfig>,
    ) -> IndexMap<String, config_types::McpServerConfig> {
        let sessions = self.all_open_sessions().await;
        if sessions.is_empty() {
            return disk_servers.clone();
        }
        let overlays: Vec<SessionOverlay> =
            sessions.iter().map(|s| s.overlay.read().clone()).collect();
        let mut out = IndexMap::with_capacity(disk_servers.len());
        for (name, cfg) in disk_servers {
            let mut eff = cfg.clone();
            eff.enabled = overlays
                .iter()
                .any(|ov| ov.resolve_mcp_server(name, cfg.enabled).0);
            out.insert(name.clone(), eff);
        }
        out
    }

    /// Non-blocking background sync of `McpPool` respecting all open session overlays.
    pub async fn sync_mcp_servers_background(self: &Arc<Self>, cwd: &Path) {
        self.ensure_background_services();
        let disk_servers = self.config.read().mcp_servers.clone();
        let effective = self.effective_mcp_configs_for_pool(&disk_servers).await;
        let _ = self.mcp_pool.sync_configs_background(effective, cwd);
    }

    pub async fn sync_mcp_servers(&self, cwd: &Path) {
        let disk_servers = self.config.read().mcp_servers.clone();
        let effective = self.effective_mcp_configs_for_pool(&disk_servers).await;
        self.mcp_pool.sync_configs(effective, cwd).await;
    }

    /// Synchronize MCP servers in the background without blocking interactive startup;
    /// `grace` is retained for backwards callers and only waits if non-zero.
    pub async fn sync_mcp_servers_bounded(self: &Arc<Self>, cwd: &Path, grace: Duration) {
        self.ensure_background_services();
        let disk_servers = self.config.read().mcp_servers.clone();
        if disk_servers.is_empty() {
            return;
        }
        let effective = self.effective_mcp_configs_for_pool(&disk_servers).await;
        let handles = self.mcp_pool.sync_configs_background(effective, cwd);
        if !grace.is_zero() {
            let _ = tokio::time::timeout(grace, async move {
                for h in handles {
                    let _ = h.await;
                }
            })
            .await;
        }
    }

    pub async fn list_agents(&self) -> Vec<AgentDefinition> {
        if let Some(state) = self.active_state().await {
            state.agent_defs.read().clone()
        } else {
            let cwd = self.base_cwd.read().clone();
            crate::presets::discover_agent_catalog(&cwd, &[], None)
        }
    }

    pub async fn list_hooks(&self) -> crate::types::HooksListResponse {
        self.list_hooks_for(None).await
    }

    pub async fn list_hooks_for(
        &self,
        session_id: Option<&str>,
    ) -> crate::types::HooksListResponse {
        if let Some(state) = self.resolve_optional_session(session_id).await {
            state.hooks.list_hooks()
        } else {
            let cwd = self.base_cwd.read().clone();
            RuntimeHooks::load_for_cwd_in(&cwd, &self.grow_home).list_hooks()
        }
    }

    pub async fn apply_hooks_action(
        &self,
        action: crate::types::HooksAction,
    ) -> crate::types::ActionOutcome {
        self.apply_hooks_action_with_scope_for(None, action, OverrideScopeKind::GlobalDisk)
            .await
    }

    pub async fn apply_hooks_action_with_scope(
        &self,
        action: crate::types::HooksAction,
        scope: OverrideScopeKind,
    ) -> crate::types::ActionOutcome {
        self.apply_hooks_action_with_scope_for(None, action, scope)
            .await
    }

    pub async fn apply_hooks_action_with_scope_for(
        &self,
        session_id: Option<&str>,
        action: crate::types::HooksAction,
        scope: OverrideScopeKind,
    ) -> crate::types::ActionOutcome {
        let outcome = match (action.clone(), scope) {
            (crate::types::HooksAction::Enable { hook_name }, OverrideScopeKind::Session) => {
                self.set_hook_session_override_for(session_id, &hook_name, TriStateOverride::Enabled)
                    .await
            }
            (crate::types::HooksAction::Disable { hook_name }, OverrideScopeKind::Session) => {
                self.set_hook_session_override_for(
                    session_id,
                    &hook_name,
                    TriStateOverride::Disabled,
                )
                .await
            }
            (
                crate::types::HooksAction::ToggleSource {
                    hook_names,
                    disable,
                },
                OverrideScopeKind::Session,
            ) => {
                let target = if disable {
                    TriStateOverride::Disabled
                } else {
                    TriStateOverride::Enabled
                };
                if let Some(state) = self.resolve_optional_session(session_id).await {
                    {
                        let mut ov = state.overlay.write();
                        for name in &hook_names {
                            ov.set_hook(name, target);
                        }
                        state.hooks.apply_session_overlay(&ov);
                    }
                    crate::types::ActionOutcome {
                        status: crate::types::OutcomeStatus::Success,
                        message: format!(
                            "{} {} hook(s) (this session)",
                            if disable { "Disabled" } else { "Enabled" },
                            hook_names.len()
                        ),
                        requires_reload: false,
                        requires_restart: false,
                    }
                } else {
                    crate::types::ActionOutcome {
                        status: crate::types::OutcomeStatus::ValidationError,
                        message: "No active session for session-scoped hook override".to_owned(),
                        requires_reload: false,
                        requires_restart: false,
                    }
                }
            }
            (act, _) => {
                let is_trust_grant = matches!(act, crate::types::HooksAction::TrustProject);
                // GlobalDisk (or Reload / Add / Remove / TrustProject): mutate disk & clear redundant session overlay keys.
                let outcome = if let Some(state) = self.resolve_optional_session(session_id).await {
                    let res = state.hooks.apply_action(act.clone());
                    if res.status == crate::types::OutcomeStatus::Success {
                        {
                            let mut ov = state.overlay.write();
                            match &act {
                                crate::types::HooksAction::Enable { hook_name }
                                | crate::types::HooksAction::Disable { hook_name } => {
                                    ov.set_hook(hook_name, TriStateOverride::Inherit);
                                }
                                crate::types::HooksAction::ToggleSource { hook_names, .. } => {
                                    for name in hook_names {
                                        ov.set_hook(name, TriStateOverride::Inherit);
                                    }
                                }
                                _ => {}
                            }
                            state.hooks.apply_session_overlay(&ov);
                        }
                        // Reload peer open sessions from disk while preserving their overlays.
                        for peer in self.all_open_sessions().await {
                            if peer.session_id != state.session_id {
                                peer.hooks.reload();
                            }
                        }
                    }
                    res
                } else {
                    let cwd = self.base_cwd.read().clone();
                    RuntimeHooks::load_for_cwd_in(&cwd, &self.grow_home).apply_action(act)
                };
                if is_trust_grant && outcome.status == crate::types::OutcomeStatus::Success {
                    // Project trust unlocks project-scoped `.grow/skills/`; refresh live skills immediately.
                    for open in self.all_open_sessions().await {
                        let _ = self.refresh_active_skills_surface(&open).await;
                    }
                }
                let config_file = self.grow_home.join("config.toml");
                if let Ok(bytes) = std::fs::read(&config_file) {
                    self.echo_guard.record_write(&config_file, &bytes);
                }
                outcome
            }
        };
        let list = self.list_hooks_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::HooksUpdated(list));
        outcome
    }

    pub async fn reset_hook_override(&self, hook_name: &str) -> crate::types::ActionOutcome {
        self.reset_hook_override_for(None, hook_name).await
    }

    pub async fn reset_hook_override_for(
        &self,
        session_id: Option<&str>,
        hook_name: &str,
    ) -> crate::types::ActionOutcome {
        let outcome = self
            .set_hook_session_override_for(session_id, hook_name, TriStateOverride::Inherit)
            .await;
        let list = self.list_hooks_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::HooksUpdated(list));
        outcome
    }

    pub(super) async fn set_hook_session_override_for(
        &self,
        session_id: Option<&str>,
        hook_name: &str,
        override_state: TriStateOverride,
    ) -> crate::types::ActionOutcome {
        let Some(state) = self.resolve_optional_session(session_id).await else {
            return crate::types::ActionOutcome {
                status: crate::types::OutcomeStatus::ValidationError,
                message: "No active session for session-scoped hook override".to_owned(),
                requires_reload: false,
                requires_restart: false,
            };
        };
        {
            let mut ov = state.overlay.write();
            ov.set_hook(hook_name, override_state);
            state.hooks.apply_session_overlay(&ov);
        }
        let msg = match override_state {
            TriStateOverride::Enabled => format!("Enabled hook '{hook_name}' (this session)"),
            TriStateOverride::Disabled => format!("Disabled hook '{hook_name}' (this session)"),
            TriStateOverride::Inherit => format!("Reset hook '{hook_name}' to global config"),
        };
        crate::types::ActionOutcome {
            status: crate::types::OutcomeStatus::Success,
            message: msg,
            requires_reload: false,
            requires_restart: false,
        }
    }

    pub async fn list_mcp_servers_info(&self) -> crate::types::McpServersListResponse {
        self.list_mcp_servers_info_for(None).await
    }

    pub async fn list_mcp_servers_info_for(
        &self,
        session_id: Option<&str>,
    ) -> crate::types::McpServersListResponse {
        let cfg = self.config.read().clone();
        let overlay = self
            .resolve_optional_session(session_id)
            .await
            .map(|s| s.overlay.read().clone())
            .unwrap_or_default();
        let live_servers = self.mcp_pool.list_servers_now();
        let mut servers = Vec::with_capacity(cfg.mcp_servers.len());
        for (name, server_cfg) in &cfg.mcp_servers {
            let (effective_enabled, provenance) = overlay.resolve_mcp_server(name, server_cfg.enabled);
            let status_entry = live_servers.iter().find(|s| &s.name == name);
            let status = if !effective_enabled {
                Some(crate::types::McpSessionStatus::Unavailable)
            } else {
                status_entry.map(|s| match s.status {
                    mcp::McpServerStatus::Ready { .. } => crate::types::McpSessionStatus::Ready,
                    mcp::McpServerStatus::Connecting => crate::types::McpSessionStatus::Initializing,
                    mcp::McpServerStatus::Failed { .. } | mcp::McpServerStatus::Disabled => {
                        crate::types::McpSessionStatus::Unavailable
                    }
                })
            };
            let disk_disabled_tools = cfg
                .mcp_disabled_tools
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let tools: Vec<crate::types::McpToolInfo> = status_entry
                .map(|s| {
                    s.tools
                        .iter()
                        .map(|t| {
                            let canonical_name = canonical_mcp_tool_name(&t.server_name, &t.tool_name);
                            let disk_tool_enabled = !disk_disabled_tools.iter().any(|d| {
                                d == &t.tool_name || d == &t.qualified_name || d == &canonical_name
                            });
                            let (tool_enabled, tool_prov) =
                                overlay.resolve_mcp_tool(name, &t.tool_name, disk_tool_enabled);
                            crate::types::McpToolInfo {
                                name: t.tool_name.clone(),
                                description: if t.description.is_empty() {
                                    None
                                } else {
                                    Some(t.description.clone())
                                },
                                enabled: tool_enabled,
                                disk_enabled: disk_tool_enabled,
                                provenance: tool_prov,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            servers.push(crate::types::McpServerInfo {
                name: name.clone(),
                enabled: effective_enabled,
                disk_enabled: server_cfg.enabled,
                provenance,
                status,
                tool_count: tools.len(),
                tools,
                config_source: Some("config.toml".to_owned()),
            });
        }
        crate::types::McpServersListResponse { servers }
    }

    pub async fn list_skills_with_overrides(
        &self,
    ) -> (Vec<SkillInfo>, BTreeMap<String, TriStateOverride>) {
        self.list_skills_with_overrides_for(None).await
    }

    pub async fn list_skills_with_overrides_for(
        &self,
        session_id: Option<&str>,
    ) -> (Vec<SkillInfo>, BTreeMap<String, TriStateOverride>) {
        if let Some(state) = self.resolve_optional_session(session_id).await {
            let overlay = state.overlay.read().clone();
            let mut skills = state.available_skills.read().clone();
            apply_skill_overlay(&mut skills, &overlay);
            return (skills, overlay.skills);
        }
        let cfg = self.config.read().clone();
        let cwd = self.base_cwd.read().clone();
        let skills = discover_available_skills_in_home(&self.grow_home, &cwd, &cfg).await;
        (skills, BTreeMap::new())
    }

    pub async fn session_overlay_snapshot(&self) -> SessionOverlay {
        self.session_overlay_snapshot_for(None).await
    }

    pub async fn session_overlay_snapshot_for(&self, session_id: Option<&str>) -> SessionOverlay {
        self.resolve_optional_session(session_id)
            .await
            .map(|s| s.overlay.read().clone())
            .unwrap_or_default()
    }

    /// Inspect resolved tools in the active Solaris v0.8.0 session (`session.list_tools`).
    pub async fn active_session_tools(&self) -> anyhow::Result<Vec<SessionToolEntry>> {
        self.active_session_tools_for(None).await
    }

    pub async fn active_session_tools_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<Vec<SessionToolEntry>> {
        let state = self.session_state(session_id).await?;
        state
            .session
            .list_tools(Some("main"), None)
            .map_err(|e| anyhow::anyhow!("list_tools failed ({}): {e}", e.code))
    }

    /// Inspect server-registered Solaris v0.9.0 skills for the focused session.
    pub async fn active_server_skills(&self) -> anyhow::Result<Vec<solaris_agent::SkillSummary>> {
        let state = self.require_active().await?;
        state
            .server
            .list_skills(None)
            .map_err(|e| anyhow::anyhow!("list_skills failed ({}): {e}", e.code))
    }

    /// Toggle an MCP server with explicit scope (`Session` or `GlobalDisk`).
    pub async fn set_mcp_server_enabled(
        self: &Arc<Self>,
        server_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        self.set_mcp_server_enabled_for(None, server_name, enabled, scope)
            .await
    }

    pub async fn set_mcp_server_enabled_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        server_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        let cwd = self.effective_watch_cwd().await;
        let group_id = mcp_tool_group_id(server_name);
        match scope {
            OverrideScopeKind::Session => {
                let state = self.session_state(session_id).await?;
                let target = TriStateOverride::from_enabled(enabled);
                state.overlay.write().set_mcp_server(server_name, target);
                state
                    .session
                    .set_overrides(
                        SessionOverridesPatch::new().with_group(&group_id, target.to_tool_override_state()),
                        OverrideScope::Session,
                    )
                    .await
                    .map_err(|e| anyhow::anyhow!("set_overrides failed ({}): {e}", e.code))?;
                let _ = state
                    .session
                    .set_overrides(
                        SessionOverridesPatch::new()
                            .with_group(&group_id, ToolOverrideState::Inherit),
                        OverrideScope::Memory,
                    )
                    .await;
                // Demand-driven background sync in McpPool (respecting union across all open sessions).
                self.sync_mcp_servers_background(&cwd).await;
                let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
                self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
                    .await;
            }
            OverrideScopeKind::GlobalDisk => {
                crate::config::save_mcp_server_enabled_in_home(
                    &self.grow_home,
                    server_name,
                    enabled,
                    &cwd,
                    Some(&self.echo_guard),
                )
                .await?;
                // Clear redundant session overrides on the targeted session so provenance returns to Disk.
                if let Some(state) = self.resolve_optional_session(session_id).await {
                    state
                        .overlay
                        .write()
                        .set_mcp_server(server_name, TriStateOverride::Inherit);
                    let clear_patch = SessionOverridesPatch::new()
                        .with_group(&group_id, ToolOverrideState::Inherit);
                    let _ = state
                        .session
                        .set_overrides(clear_patch.clone(), OverrideScope::Session)
                        .await;
                    let _ = state
                        .session
                        .set_overrides(clear_patch, OverrideScope::Memory)
                        .await;
                }
                let _ = self.reload_config(Some(&cwd));
                self.sync_mcp_servers_background(&cwd).await;
                let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
                self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
                    .await;
            }
        }
        let resp = self.list_mcp_servers_info_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp.clone()));
        Ok(resp)
    }

    /// Clear a session-only override for an MCP server, returning it to `Disk` authority.
    pub async fn reset_mcp_server_override(
        self: &Arc<Self>,
        server_name: &str,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        self.reset_mcp_server_override_for(None, server_name).await
    }

    pub async fn reset_mcp_server_override_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        server_name: &str,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        let state = self.session_state(session_id).await?;
        let cwd = state.cwd.clone();
        let group_id = mcp_tool_group_id(server_name);
        state
            .overlay
            .write()
            .set_mcp_server(server_name, TriStateOverride::Inherit);
        let clear_patch =
            SessionOverridesPatch::new().with_group(&group_id, ToolOverrideState::Inherit);
        state
            .session
            .set_overrides(clear_patch.clone(), OverrideScope::Session)
            .await
            .map_err(|e| anyhow::anyhow!("reset override failed ({}): {e}", e.code))?;
        let _ = state
            .session
            .set_overrides(clear_patch, OverrideScope::Memory)
            .await;
        self.sync_mcp_servers_background(&cwd).await;
        let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
        self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
            .await;
        let resp = self.list_mcp_servers_info_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp.clone()));
        Ok(resp)
    }

    /// Toggle an individual MCP tool with explicit scope (`Session` or `GlobalDisk`).
    pub async fn set_mcp_tool_enabled(
        self: &Arc<Self>,
        server_name: &str,
        tool_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        self.set_mcp_tool_enabled_for(None, server_name, tool_name, enabled, scope)
            .await
    }

    pub async fn set_mcp_tool_enabled_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        server_name: &str,
        tool_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        let cwd = self.effective_watch_cwd().await;
        let canonical_name = canonical_mcp_tool_name(server_name, tool_name);
        match scope {
            OverrideScopeKind::Session => {
                let state = self.session_state(session_id).await?;
                let target = TriStateOverride::from_enabled(enabled);
                state
                    .overlay
                    .write()
                    .set_mcp_tool(server_name, tool_name, target);
                // Rebuild server group so a disk-disabled tool overridden to Enabled enters the group.
                let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
                self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
                    .await;
                state
                    .session
                    .set_overrides(
                        SessionOverridesPatch::new().with_tool(&canonical_name, target.to_tool_override_state()),
                        OverrideScope::Session,
                    )
                    .await
                    .map_err(|e| anyhow::anyhow!("set_overrides tool failed ({}): {e}", e.code))?;
                let _ = state
                    .session
                    .set_overrides(
                        SessionOverridesPatch::new()
                            .with_tool(&canonical_name, ToolOverrideState::Inherit),
                        OverrideScope::Memory,
                    )
                    .await;
            }
            OverrideScopeKind::GlobalDisk => {
                crate::config::save_mcp_tool_toggle_in_home(
                    &self.grow_home,
                    server_name,
                    tool_name,
                    enabled,
                    &cwd,
                    Some(&self.echo_guard),
                )
                .await?;
                if let Some(state) = self.resolve_optional_session(session_id).await {
                    state
                        .overlay
                        .write()
                        .set_mcp_tool(server_name, tool_name, TriStateOverride::Inherit);
                    let clear_patch = SessionOverridesPatch::new()
                        .with_tool(&canonical_name, ToolOverrideState::Inherit);
                    let _ = state
                        .session
                        .set_overrides(clear_patch.clone(), OverrideScope::Session)
                        .await;
                    let _ = state
                        .session
                        .set_overrides(clear_patch, OverrideScope::Memory)
                        .await;
                }
                let _ = self.reload_config(Some(&cwd));
                let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
                self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
                    .await;
            }
        }
        let resp = self.list_mcp_servers_info_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp.clone()));
        Ok(resp)
    }

    pub async fn reset_mcp_tool_override(
        self: &Arc<Self>,
        server_name: &str,
        tool_name: &str,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        self.reset_mcp_tool_override_for(None, server_name, tool_name)
            .await
    }

    pub async fn reset_mcp_tool_override_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        server_name: &str,
        tool_name: &str,
    ) -> anyhow::Result<crate::types::McpServersListResponse> {
        let state = self.session_state(session_id).await?;
        let canonical_name = canonical_mcp_tool_name(server_name, tool_name);
        state
            .overlay
            .write()
            .set_mcp_tool(server_name, tool_name, TriStateOverride::Inherit);
        let clear_patch =
            SessionOverridesPatch::new().with_tool(&canonical_name, ToolOverrideState::Inherit);
        state
            .session
            .set_overrides(clear_patch.clone(), OverrideScope::Session)
            .await
            .map_err(|e| anyhow::anyhow!("reset tool override failed ({}): {e}", e.code))?;
        let _ = state
            .session
            .set_overrides(clear_patch, OverrideScope::Memory)
            .await;
        let changed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
        self.reconcile_mcp_servers_into_active(&changed, &HashSet::new())
            .await;
        let resp = self.list_mcp_servers_info_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp.clone()));
        Ok(resp)
    }

    /// Enable, disable, or reset (`Inherit`) a built-in core tool for the target session via
    /// Solaris branch-scoped `OverrideScope::Session` (survives `--resume`, `/fork`, and `/rewind`).
    pub async fn set_tool_override_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        tool_name: &str,
        override_state: TriStateOverride,
    ) -> anyhow::Result<solaris_agent::SessionOverridesView> {
        let state = self.session_state(session_id).await?;
        let view = state
            .session
            .set_overrides(
                SessionOverridesPatch::new().with_tool(tool_name, override_state.to_tool_override_state()),
                OverrideScope::Session,
            )
            .await
            .map_err(|e| anyhow::anyhow!("set_tool_override failed ({}): {e}", e.code))?;
        // The Goal lifecycle owns its memory override independently of user settings.
        if tool_name != GET_GOAL_TOOL_NAME {
            let _ = state
                .session
                .set_overrides(
                    SessionOverridesPatch::new().with_tool(tool_name, ToolOverrideState::Inherit),
                    OverrideScope::Memory,
                )
                .await;
        }
        state.overlay.write().set_core_tool(tool_name, override_state);
        Ok(view)
    }

    /// Inspect the current Solaris 3-layer tool override state for a session.
    pub async fn session_overrides_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<solaris_agent::SessionOverridesView> {
        let state = self.session_state(session_id).await?;
        state
            .session
            .overrides()
            .map_err(|e| anyhow::anyhow!("read session overrides failed ({}): {e}", e.code))
    }

    /// Update durable positive-integer (`>= 1`) session hard limits via Solaris `Session::update_limits`.
    ///
    /// Explicitly decoupled from Goal's resettable soft budgets: keys cannot be deleted via `null`,
    /// only raised or lowered to another positive integer.
    pub async fn update_session_limits_for(
        &self,
        session_id: Option<&str>,
        patch: crate::types::SessionLimitsPatch,
    ) -> anyhow::Result<BTreeMap<String, u64>> {
        patch.validate().map_err(|e| anyhow::anyhow!(e))?;
        let state = self.session_state(session_id).await?;
        if patch.is_empty() {
            return Ok(state.meta.read().limit_overrides.clone());
        }
        let updated = state
            .session
            .update_limits(patch.to_runtime_json())
            .await
            .map_err(|e| anyhow::anyhow!("update_limits failed ({}): {e}", e.code))?;
        let mut merged = BTreeMap::new();
        if let Some(obj) = updated.as_object() {
            for (k, v) in obj {
                if let Some(n) = v.as_u64() {
                    merged.insert(k.clone(), n);
                }
            }
        }
        let meta_snap = {
            let mut m = state.meta.write();
            m.limit_overrides = merged.clone();
            m.updated_at_ms = chrono::Utc::now().timestamp_millis();
            m.clone()
        };
        persist_session_metadata(&state.session, &meta_snap).await;
        Ok(merged)
    }

    /// Return the currently mirrored durable session hard limit overrides (without writing to the journal).
    pub async fn session_limits_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<BTreeMap<String, u64>> {
        let state = self.session_state(session_id).await?;
        Ok(state.meta.read().limit_overrides.clone())
    }

    /// Add or update an MCP server on disk, suppress watcher echo, reload config, and sync in background.
    pub async fn upsert_mcp_server(
        self: &Arc<Self>,
        name: &str,
        server_cfg: &config_types::McpServerConfig,
    ) -> anyhow::Result<()> {
        let cwd = self.effective_watch_cwd().await;
        let path = self.grow_home.join("config.toml");
        crate::config::save_mcp_server_config_at_with_guard(
            &path,
            name,
            server_cfg,
            Some(&self.echo_guard),
        )
        .await?;
        let _ = self.reload_config(Some(&cwd));
        self.sync_mcp_servers_background(&cwd).await;
        let resp = self.list_mcp_servers_info().await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp));
        Ok(())
    }

    /// Delete an MCP server from disk, clear session overrides across open sessions, remove its
    /// dynamic tool group, and sync `McpPool` in background.
    pub async fn delete_mcp_server(self: &Arc<Self>, server_name: &str) -> anyhow::Result<()> {
        let cwd = self.effective_watch_cwd().await;
        let path = self.grow_home.join("config.toml");
        crate::config::delete_mcp_server_config_at_with_guard(
            &path,
            server_name,
            Some(&self.echo_guard),
        )
        .await?;
        let gid = mcp_tool_group_id(server_name);
        for state in self.all_open_sessions().await {
            state
                .overlay
                .write()
                .set_mcp_server(server_name, TriStateOverride::Inherit);
            let clear_patch =
                SessionOverridesPatch::new().with_group(&gid, ToolOverrideState::Inherit);
            let _ = state
                .session
                .set_overrides(clear_patch.clone(), OverrideScope::Session)
                .await;
            let _ = state
                .session
                .set_overrides(clear_patch, OverrideScope::Memory)
                .await;
        }
        let _ = self.reload_config(Some(&cwd));
        self.sync_mcp_servers_background(&cwd).await;
        let removed: HashSet<String> = [server_name.to_owned()].into_iter().collect();
        self.reconcile_mcp_servers_into_active(&HashSet::new(), &removed)
            .await;
        let resp = self.list_mcp_servers_info().await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(resp));
        Ok(())
    }

    /// Toggle a skill with explicit scope (`Session` or `GlobalDisk`) and atomically
    /// refresh open session skills via Solaris pure in-memory `UpdateSurfacePatch::with_skills`.
    pub async fn set_skill_enabled(
        self: &Arc<Self>,
        skill_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<Vec<SkillInfo>> {
        self.set_skill_enabled_for(None, skill_name, enabled, scope)
            .await
    }

    pub async fn set_skill_enabled_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        skill_name: &str,
        enabled: bool,
        scope: OverrideScopeKind,
    ) -> anyhow::Result<Vec<SkillInfo>> {
        let cwd = self.effective_watch_cwd().await;
        match scope {
            OverrideScopeKind::Session => {
                let state = self.session_state(session_id).await?;
                state
                    .overlay
                    .write()
                    .set_skill(skill_name, TriStateOverride::from_enabled(enabled));
                self.refresh_active_skills_surface(&state).await?;
            }
            OverrideScopeKind::GlobalDisk => {
                crate::config::save_skill_toggle_in_home(
                    &self.grow_home,
                    skill_name,
                    enabled,
                    Some(&self.echo_guard),
                )
                .await?;
                if let Some(state) = self.resolve_optional_session(session_id).await {
                    state
                        .overlay
                        .write()
                        .set_skill(skill_name, TriStateOverride::Inherit);
                }
                let _ = self.reload_config(Some(&cwd));
                for state in self.all_open_sessions().await {
                    let _ = self.refresh_active_skills_surface(&state).await;
                }
            }
        }
        let (skills, overrides) = self.list_skills_with_overrides_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::SkillsUpdated {
            skills: skills.clone(),
            session_overrides: overrides,
        });
        Ok(skills)
    }

    pub async fn reset_skill_override(
        self: &Arc<Self>,
        skill_name: &str,
    ) -> anyhow::Result<Vec<SkillInfo>> {
        self.reset_skill_override_for(None, skill_name).await
    }

    pub async fn reset_skill_override_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        skill_name: &str,
    ) -> anyhow::Result<Vec<SkillInfo>> {
        let state = self.session_state(session_id).await?;
        state
            .overlay
            .write()
            .set_skill(skill_name, TriStateOverride::Inherit);
        self.refresh_active_skills_surface(&state).await?;
        let (skills, overrides) = self.list_skills_with_overrides_for(session_id).await;
        let _ = self.event_tx.send(RuntimeEvent::SkillsUpdated {
            skills: skills.clone(),
            session_overrides: overrides,
        });
        Ok(skills)
    }

    pub(super) async fn reconcile_all_mcp_groups_into_active(&self) {
        let names: HashSet<String> = self
            .config
            .read()
            .mcp_servers
            .keys()
            .cloned()
            .collect();
        self.reconcile_mcp_servers_into_active(&names, &HashSet::new())
            .await;
    }

    pub(super) async fn reconcile_mcp_servers_into_active(
        &self,
        changed_servers: &HashSet<String>,
        removed_servers: &HashSet<String>,
    ) {
        let _guard = self.reconcile_lock.lock().await;
        let open_sessions = self.all_open_sessions().await;
        self.apply_mcp_groups(&open_sessions, changed_servers, removed_servers)
            .await;
    }

    // Caller holds reconcile_lock so an earlier snapshot cannot overwrite a later one.
    pub(super) async fn apply_mcp_groups(
        &self,
        open_sessions: &[Arc<ActiveSessionState>],
        changed_servers: &HashSet<String>,
        removed_servers: &HashSet<String>,
    ) {
        if open_sessions.is_empty() || (changed_servers.is_empty() && removed_servers.is_empty()) {
            return;
        }
        let cfg = self.config.read().clone();
        let live_snaps = self.mcp_pool.list_servers_now();

        for state in open_sessions {
            let overlay = state.overlay.read().clone();
            let mut patch = UpdateSurfacePatch::new();
            let mut has_changes = false;

            for removed in removed_servers {
                let gid = mcp_tool_group_id(removed);
                patch = patch.remove_tool_group(gid);
                has_changes = true;
            }

            for server_name in changed_servers {
                let gid = mcp_tool_group_id(server_name);
                let Some(server_cfg) = cfg.mcp_servers.get(server_name) else {
                    patch = patch.remove_tool_group(gid);
                    has_changes = true;
                    continue;
                };
                let snap_opt = live_snaps.iter().find(|s| &s.name == server_name);
                let tools: &[mcp::McpToolDescriptor] = snap_opt
                    .filter(|s| matches!(s.status, mcp::McpServerStatus::Ready { .. }))
                    .map(|s| s.tools.as_slice())
                    .unwrap_or(&[]);
                if tools.is_empty() {
                    // A replacement connection cannot inherit the retired catalog.
                    patch = patch.remove_tool_group(gid);
                    has_changes = true;
                    continue;
                }
                let disabled_tools = cfg
                    .mcp_disabled_tools
                    .get(server_name)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let upd = build_mcp_tool_group_update(
                    server_name,
                    tools,
                    server_cfg.enabled,
                    disabled_tools,
                    &overlay,
                    &self.mcp_pool,
                    &state.cwd,
                    &state.hooks,
                    &state.gate,
                    &state.core_tool_names_set,
                );
                patch = patch.with_tool_group(gid, upd);
                has_changes = true;
            }

            if has_changes
                && let Err(err) = state.server.update_surface(patch).await
            {
                tracing::warn!(
                    session_id = %state.session_id,
                    error = %err,
                    "update_surface for dynamic MCP tool groups failed"
                );
            }
        }
    }

    /// Re-discover effective skills (`Disk ⊕ SessionOverlay`, respecting workspace trust) and
    /// apply pure in-memory `AgentServer::update_surface(UpdateSurfacePatch::with_skills)`.
    pub(super) async fn refresh_active_skills_surface(&self, state: &Arc<ActiveSessionState>) -> anyhow::Result<()> {
        let _guard = self.reconcile_lock.lock().await;
        let cfg = self.config.read().clone();
        let overlay = state.overlay.read().clone();
        let mut skills =
            discover_available_skills_in_home(&self.grow_home, &state.cwd, &cfg).await;
        apply_skill_overlay(&mut skills, &overlay);
        let (skill_defs, skills_knowledge) = build_skills_surface(&skills);
        *state.available_skills.write() = skills;

        let profile_default_model = resolve_profile_default_model(&cfg, &cfg.models);
        let default_root_agent = state
            .agent_defs
            .read()
            .iter()
            .find(|d| d.name == "grow")
            .cloned()
            .unwrap_or_else(AgentDefinition::default_grow_build);

        let profiles = build_runtime_profiles(
            &default_root_agent.name,
            state.primary_presets.read().clone(),
            &state.subagent_entries.read(),
            &profile_default_model,
            &cfg,
            &cfg.models,
            &state.all_tool_names,
            &state.read_only_tool_names,
            &state.serial_tool_names,
            state.cli_tools.as_deref(),
            state.cli_disallowed_tools.as_deref(),
            state.output_schema.clone(),
            skills_knowledge,
            state.max_turns_override,
            Arc::clone(&state.hooks),
            Arc::clone(&state.draft_queue),
            Arc::clone(&state.goal),
            Arc::clone(&state.meta),
            Arc::clone(&state.gate),
            self.event_tx.scoped(&state.session_id),
        )?;

        let patch = UpdateSurfacePatch::new()
            .with_skills(skill_defs)
            .with_profiles(profiles);
        state
            .server
            .update_surface(patch)
            .await
            .map_err(|e| anyhow::anyhow!("update_surface(skills) failed ({}): {e}", e.code))?;
        Ok(())
    }

    /// Reconcile live runtime state against all disk config, MCP, skills, hooks, and agents
    /// without disturbing active conversation history or ephemeral `SessionOverlay` overrides.
    pub async fn reconcile_from_disk(self: &Arc<Self>) -> anyhow::Result<Vec<ConfigDomain>> {
        self.reconcile_from_disk_with_hint(WatchDiff {
            config_changed: true,
            skills_changed: true,
            hooks_changed: true,
            agents_changed: true,
        })
        .await
    }

    pub(super) async fn reconcile_from_disk_with_hint(
        self: &Arc<Self>,
        hint: WatchDiff,
    ) -> anyhow::Result<Vec<ConfigDomain>> {
        let cwd = self.effective_watch_cwd().await;
        let mut changed_domains: Vec<ConfigDomain> = Vec::new();

        let prev_cfg = self.config.read().clone();
        let prev_hashes = self.domain_hashes.read().clone();

        let next_cfg = if hint.config_changed {
            match RuntimeConfig::load_in(&self.grow_home, Some(&cwd)) {
                Ok(parsed) => {
                    let next_hashes = ConfigDomainHashes::from_config(&parsed);
                    changed_domains.extend(prev_hashes.diff_domains(&next_hashes));
                    *self.domain_hashes.write() = next_hashes;
                    *self.config.write() = parsed.clone();
                    parsed
                }
                Err(err) => {
                    anyhow::bail!("config reload parse error (keeping previous snapshot): {err}");
                }
            }
        } else {
            prev_cfg.clone()
        };

        if hint.skills_changed && !changed_domains.contains(&ConfigDomain::Skills) {
            changed_domains.push(ConfigDomain::Skills);
        }
        if hint.hooks_changed && !changed_domains.contains(&ConfigDomain::Hooks) {
            changed_domains.push(ConfigDomain::Hooks);
        }
        if hint.agents_changed && !changed_domains.contains(&ConfigDomain::Agents) {
            changed_domains.push(ConfigDomain::Agents);
        }

        if changed_domains.is_empty() {
            return Ok(changed_domains);
        }

        self.invalidate_prompt_catalog_cache();

        let open_sessions = self.all_open_sessions().await;
        let active_state = self.active_state().await;

        // 1. Permissions domain -> update live gate rules, subagent mode, classifier & goal
        //    completion verification in-place across all open sessions.
        if changed_domains.contains(&ConfigDomain::Permissions) {
            for state in &open_sessions {
                *state.gate.permission_rules.write() = next_cfg.permission_rules.clone();
                *state.gate.subagent_permission_mode.write() = next_cfg.subagent_permission_mode;
                *state.gate.classifier_model.write() = next_cfg.classifier_model.clone();
                state
                    .gate
                    .set_goal_verify_completion(next_cfg.goal_verify_completion);
                state.gate.bump_permission_mode_epoch();
            }
        }

        // 1b. UI domain -> propagate `[ui].combine_queued_prompts` to all open sessions.
        if changed_domains.contains(&ConfigDomain::Ui) {
            for state in &open_sessions {
                state
                    .gate
                    .set_combine_queued_prompts(next_cfg.combine_queued_prompts);
            }
        }

        // 2. Hooks domain -> reload disk hooks across all open sessions while preserving each SessionOverlay.
        if changed_domains.contains(&ConfigDomain::Hooks) {
            for state in &open_sessions {
                state.hooks.reload();
            }
            let hooks_list = self.list_hooks().await;
            let _ = self.event_tx.send(RuntimeEvent::HooksUpdated(hooks_list));
        }

        // 3. MCP domain -> sync pool in background + update dynamic tool groups across all open sessions.
        if changed_domains.contains(&ConfigDomain::Mcp) {
            self.sync_mcp_servers_background(&cwd).await;
            let mut changed_names: HashSet<String> = next_cfg.mcp_servers.keys().cloned().collect();
            let mut removed_names: HashSet<String> = HashSet::new();
            for old_name in prev_cfg.mcp_servers.keys() {
                if !next_cfg.mcp_servers.contains_key(old_name) {
                    removed_names.insert(old_name.clone());
                    changed_names.remove(old_name);
                }
            }
            self.reconcile_mcp_servers_into_active(&changed_names, &removed_names)
                .await;
            let mcp_info = self.list_mcp_servers_info().await;
            let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(mcp_info));
        }

        // 4. Models / Retry / Skills / Agents / MCP empty<->non-empty transition ->
        //    atomic `AgentServer::update_surface` across all open sessions.
        let mcp_presence_crossed = prev_cfg.mcp_servers.is_empty() != next_cfg.mcp_servers.is_empty();
        let needs_surface_update = mcp_presence_crossed
            || changed_domains.iter().any(|d| {
                matches!(
                    d,
                    ConfigDomain::Models
                        | ConfigDomain::Retry
                        | ConfigDomain::Skills
                        | ConfigDomain::Agents
                )
            });
        if needs_surface_update {
            let models_changed = changed_domains.contains(&ConfigDomain::Models);
            let skills_changed = changed_domains.contains(&ConfigDomain::Skills);
            let agents_changed = changed_domains.contains(&ConfigDomain::Agents);
            let available_models_snapshot: Vec<ModelInfo> = if models_changed {
                next_cfg
                    .models
                    .values()
                    .map(ModelInfo::from_resolved)
                    .collect()
            } else {
                Vec::new()
            };
            for state in &open_sessions {
                let _guard = self.reconcile_lock.lock().await;
                let overlay = state.overlay.read().clone();

                let providers = if models_changed {
                    // Additively retain credentials so in-flight `pinned_core` turns can still
                    // authenticate against a removed model until their active turn settles.
                    let mut creds = state.known_credentials.write();
                    for (k, entry) in &next_cfg.models {
                        creds.insert(k.clone(), entry.clone());
                    }
                    drop(creds);
                    *state.live_models.write() = next_cfg.models.clone();
                    let provider_defaults = next_cfg.provider_default_groups();
                    Some(build_runtime_providers(&next_cfg.models, &provider_defaults))
                } else {
                    None
                };

                if models_changed || agents_changed || skills_changed {
                    let active_agent_snap = state.active_agent.read().clone();
                    let catalog = build_session_prompt_catalog_in(
                        &self.grow_home,
                        &state.cwd,
                        &next_cfg,
                        state.template_renderer.clone(),
                        state.is_non_interactive,
                        &state.cli_agents,
                        Some(&active_agent_snap),
                        state.extra_rules.as_deref(),
                    )
                    .await;
                    let mut skills = catalog.available_skills;
                    apply_skill_overlay(&mut skills, &overlay);
                    *state.agent_defs.write() = catalog.agent_defs;
                    *state.primary_presets.write() = catalog.primary_presets;
                    *state.subagent_entries.write() = catalog.subagent_entries;
                    *state.agents_md_section.write() = catalog.agents_md_section;
                    *state.available_skills.write() = skills;
                }

                let (skill_defs, skills_knowledge) =
                    build_skills_surface(&state.available_skills.read());
                let profile_default_model = resolve_profile_default_model(&next_cfg, &next_cfg.models);
                let default_root_agent = state
                    .agent_defs
                    .read()
                    .iter()
                    .find(|d| d.name == "grow")
                    .cloned()
                    .unwrap_or_else(AgentDefinition::default_grow_build);

                let profiles = build_runtime_profiles(
                    &default_root_agent.name,
                    state.primary_presets.read().clone(),
                    &state.subagent_entries.read(),
                    &profile_default_model,
                    &next_cfg,
                    &next_cfg.models,
                    &state.all_tool_names,
                    &state.read_only_tool_names,
                    &state.serial_tool_names,
                    state.cli_tools.as_deref(),
                    state.cli_disallowed_tools.as_deref(),
                    state.output_schema.clone(),
                    skills_knowledge,
                    state.max_turns_override,
                    Arc::clone(&state.hooks),
                    Arc::clone(&state.draft_queue),
                    Arc::clone(&state.goal),
                    Arc::clone(&state.meta),
                    Arc::clone(&state.gate),
                    self.event_tx.scoped(&state.session_id),
                )?;

                let mut patch = UpdateSurfacePatch::new().with_profiles(profiles);
                if let Some(providers) = providers {
                    patch = patch.with_providers(providers);
                }
                if agents_changed {
                    patch = patch.with_workspace_instructions(state.agents_md_section.read().clone());
                }
                if skills_changed {
                    patch = patch.with_skills(skill_defs);
                }
                state
                    .server
                    .update_surface(patch)
                    .await
                    .map_err(|e| anyhow::anyhow!("update_surface failed ({}): {e}", e.code))?;

                if models_changed {
                    if has_stale_open_binding(&state.session, &next_cfg.models) {
                        // Ignore `session-busy` when a turn is in-flight; Solaris's
                        // `BindingFallbackPolicy` already handles boundary/surface materialization.
                        let _ = state.session.rebind(None, None).await;
                    }
                    sync_main_binding_into_state(state, &self.event_tx.scoped(&state.session_id))
                        .await;
                    let mut per_session_models = SessionModelState::new(
                        state.current_model.read().clone(),
                        available_models_snapshot.clone(),
                    );
                    per_session_models.current_effort = *state.current_effort.read();
                    let _ = self.event_tx.send_for(
                        &state.session_id,
                        RuntimeEvent::ModelsUpdated(per_session_models),
                    );
                }
            }

            if models_changed {
                // Unscoped catalog broadcast keeps unbound welcome tabs synchronized;
                // bound sessions already received their authoritative session-scoped update above.
                let cur_model = active_state
                    .as_ref()
                    .map(|s| s.current_model.read().clone())
                    .or_else(|| next_cfg.default_model.clone())
                    .or_else(|| next_cfg.models.keys().next().cloned())
                    .unwrap_or_default();
                let mut model_state =
                    SessionModelState::new(cur_model, available_models_snapshot);
                model_state.current_effort = active_state
                    .as_ref()
                    .and_then(|s| *s.current_effort.read());
                let _ = self.event_tx.send(RuntimeEvent::ModelsUpdated(model_state));
            }
            if changed_domains.contains(&ConfigDomain::Skills) {
                let (skills, overrides) = self.list_skills_with_overrides().await;
                let _ = self.event_tx.send(RuntimeEvent::SkillsUpdated {
                    skills,
                    session_overrides: overrides,
                });
            }
        }

        let _ = self.event_tx.send(RuntimeEvent::ConfigReloaded {
            domains: changed_domains.clone(),
        });
        Ok(changed_domains)
    }

    /// Apply session-wide CLI tool clamps and extra rules onto a loaded/resumed session.
    pub async fn apply_cli_session_overrides(
        &self,
        cli_tools: Option<Vec<String>>,
        cli_disallowed_tools: Option<Vec<String>>,
        extra_rules: Option<String>,
    ) -> anyhow::Result<()> {
        let state = self.require_active().await?;
        let active_def = state.active_agent.read().clone();
        let behavior = *state.behavior.read();
        let plan_approved = *state.plan_approved.read();

        let mut actions = Vec::new();
        if extra_rules.as_deref().is_some_and(|r| !r.trim().is_empty()) {
            let agents_md_section = state.agents_md_section.read().clone();
            let available_skills = state.available_skills.read().clone();
            let models_snap = self.config.read().models.clone();
            let rendered = render_agent_system_prompt_with_rules(
                &active_def,
                PromptAudience::Primary,
                Some(behavior),
                &state.cwd,
                &state.template_renderer,
                state.is_non_interactive,
                agents_md_section.as_deref(),
                &available_skills,
                extra_rules.as_deref(),
                Some(&models_snap),
            )
            .await;
            actions.push(json!({"type": "instructions", "instructions": rendered}));
        }
        if cli_tools.is_some() || cli_disallowed_tools.is_some() {
            let tools = apply_cli_tool_clamps(
                effective_tools_for_agent_and_behavior(
                    &state.all_tool_names,
                    &state.read_only_tool_names,
                    &active_def,
                    behavior,
                    plan_approved,
                ),
                cli_tools.as_deref(),
                cli_disallowed_tools.as_deref(),
            );
            actions.push(json!({"type": "tools", "tools": tools}));
        }
        if !actions.is_empty() {
            let mut opts = DirectiveOptions::new();
            opts.conversation_id = Some("main".to_owned());
            state
                .session
                .directive("followUp", actions, opts)
                .await
                .map_err(|e| anyhow::anyhow!("applying CLI overrides failed: {e}"))?;
        }
        Ok(())
    }

    /// Reload config from disk and re-sync connected MCP servers in background for the active workspace.
    pub async fn refresh_mcp_and_config(self: &Arc<Self>) -> anyhow::Result<RuntimeConfig> {
        let cwd = self.effective_watch_cwd().await;
        let next = self
            .reload_config(Some(&cwd))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        self.sync_mcp_servers_background(&cwd).await;
        self.reconcile_all_mcp_groups_into_active().await;
        let info = self.list_mcp_servers_info().await;
        let _ = self.event_tx.send(RuntimeEvent::McpServersUpdated(info));
        Ok(next)
    }

}
