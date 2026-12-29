//! Session pool lifecycle: open, load, fork, rewind, volume assembly, teardown, and shutdown.

use super::*;

impl RuntimeController {
    /// Create and open a brand-new v3 Solaris `PerSessionDir` session without closing other open
    /// sessions in the controller pool, and switch focus to the newly created session.
    pub async fn new_session(
        self: &Arc<Self>,
        params: NewSessionParams,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let sid = params
            .session_id
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        let base_cwd = params.cwd.unwrap_or_else(|| self.base_cwd.read().clone());

        let cli_agents = match params.cli_agents_json.as_deref() {
            Some(raw) if !raw.trim().is_empty() => parse_cli_agents_json(raw)?,
            _ => Vec::new(),
        };

        let (effective_cwd, worktree_path) = if params.create_worktree {
            let base_clone = base_cwd.clone();
            let sid_clone = sid.clone();
            let lbl = params.worktree_label.clone();
            let wt = tokio::task::spawn_blocking(move || {
                create_isolated_worktree(
                    &base_clone,
                    &sid_clone,
                    WorktreeKind::Session,
                    WorktreeCopyMode::Dirty,
                    WorktreeType::Linked,
                    None,
                    lbl.as_deref(),
                )
            })
            .await??;
            (wt.effective_cwd, Some(wt.worktree_path))
        } else {
            (base_cwd, None)
        };

        let volume_dir = session_volume_dir_in(&self.grow_home, &sid)?;
        if volume_dir.join(crate::storage::SESSION_JOURNAL_FILENAME).exists() {
            anyhow::bail!("session '{sid}' already exists");
        }

        let mut meta = GrowSessionMeta::new(&sid, &effective_cwd);
        meta.git_head = read_git_head(&effective_cwd);
        meta.worktree_branch = params.worktree_label;
        meta.worktree_path = worktree_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        let behavior = params.behavior.unwrap_or(BehaviorId::Normal);
        meta.behavior = behavior;

        let state = self
            .open_or_create_volume(
                sid,
                volume_dir,
                effective_cwd,
                worktree_path,
                meta,
                true,
                params.model_override,
                params.effort_override,
                params.permission_mode,
                params.output_schema,
                params.agent_override,
                cli_agents,
                params.cli_tools,
                params.cli_disallowed_tools,
                params.extra_rules,
                params.max_turns,
                params.is_non_interactive,
            )
            .await?;

        let snap = build_runtime_snapshot(&state, &self.config.read());
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::Snapshot(Box::new(snap.clone())));
        Ok(snap)
    }

    /// Open and recover an existing v3 Solaris session (`StorageError::VolumeLocked` on `409`)
    /// without closing other open sessions in the controller pool.
    ///
    /// If `session_id` is already open and healthy in the session pool, switch focus to it and
    /// return a fresh lightweight snapshot while preserving its live state and ephemeral
    /// `SessionOverlay`.
    pub async fn load_session(
        self: &Arc<Self>,
        session_id: &str,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let existing = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = existing {
            if state.session.view().is_ok() {
                self.pool.lock().await.focused_id = Some(session_id.to_owned());
                let snap = build_runtime_snapshot(&state, &self.config.read());
                let _ = self.event_tx.send_for(
                    &state.session_id,
                    RuntimeEvent::Snapshot(Box::new(snap.clone())),
                );
                return Ok(snap);
            }
            // Existing handle is no longer healthy; close only this session and reopen cleanly.
            self.close_session(session_id, "reopen_unhealthy").await;
        }

        let volume_dir = session_volume_dir_in(&self.grow_home, session_id)?;
        if !volume_dir.is_dir() {
            return Err(StorageError::NotFound(session_id.to_owned()).into());
        }
        let meta = self.read_session_meta_lockfree(session_id).await?;
        let cwd = PathBuf::from(&meta.cwd);
        let model_hint = meta.model.clone();
        let worktree_path = meta.worktree_path.as_deref().map(PathBuf::from);
        let effort_hint = meta.reasoning_effort;

        let state = self
            .open_or_create_volume(
                session_id.to_owned(),
                volume_dir,
                cwd,
                worktree_path,
                meta,
                false,
                model_hint,
                effort_hint,
                None,
                None,
                None,
                Vec::new(),
                None,
                None,
                None,
                None,
                false,
            )
            .await?;

        let snap = build_runtime_snapshot(&state, &self.config.read());
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::Snapshot(Box::new(snap.clone())));
        Ok(snap)
    }

    /// Fork the currently focused session (or `parent_id`) at its current head via Solaris
    /// `AgentServer::fork_session` and optionally create an isolated Git worktree.
    pub async fn fork_session(
        self: &Arc<Self>,
        parent_id_override: Option<&str>,
        new_id: Option<&str>,
        create_worktree: bool,
        worktree_label: Option<String>,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        self.fork_session_at_point(
            parent_id_override,
            None,
            new_id,
            create_worktree,
            worktree_label,
        )
        .await
    }

    /// Fork `parent_id` (at head when `point_id` is `None`, or at a historical safe-point
    /// `point_id` — which works across processes even while `parent_id` is actively running!)
    /// using Solaris `AgentServer::fork_session`.
    ///
    /// When `parent_id` is already open in this controller's session pool, fork runs directly
    /// through the parent's own `AgentServer` without closing the parent session or losing its
    /// ephemeral `SessionOverlay`.
    pub async fn fork_session_at_point(
        self: &Arc<Self>,
        parent_id_override: Option<&str>,
        point_id: Option<&str>,
        new_id: Option<&str>,
        create_worktree: bool,
        worktree_label: Option<String>,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let (parent_id, parent_cwd, parent_meta, open_parent, inherited_overlay, inherited_memory) = {
            let guard = self.pool.lock().await;
            if let Some(id) = parent_id_override {
                if let Some(cur) = guard.sessions.get(id) {
                    (
                        cur.session_id.clone(),
                        cur.cwd.clone(),
                        cur.meta.read().clone(),
                        Some(Arc::clone(cur)),
                        cur.overlay.read().clone(),
                        cur.session.overrides().ok().map(|v| v.memory),
                    )
                } else {
                    let m = read_session_meta_in(&self.grow_home, id)?;
                    (
                        id.to_owned(),
                        PathBuf::from(&m.cwd),
                        m,
                        None,
                        SessionOverlay::default(),
                        None,
                    )
                }
            } else if let Some(cur) = guard.focused() {
                let sid = cur.session_id.clone();
                let cwd = cur.cwd.clone();
                let meta = cur.meta.read().clone();
                let ov = cur.overlay.read().clone();
                let mem = cur.session.overrides().ok().map(|v| v.memory);
                (sid, cwd, meta, Some(cur), ov, mem)
            } else {
                anyhow::bail!("no active session to fork");
            }
        };

        let child_id = new_id
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());

        let override_cwd = if create_worktree {
            let cid = child_id.clone();
            let lbl = worktree_label.clone();
            let base = parent_cwd.clone();
            let wt = tokio::task::spawn_blocking(move || {
                create_isolated_worktree(
                    &base,
                    &cid,
                    WorktreeKind::Session,
                    WorktreeCopyMode::Dirty,
                    WorktreeType::Linked,
                    None,
                    lbl.as_deref(),
                )
            })
            .await??;
            Some(wt.effective_cwd)
        } else {
            None
        };

        let effective_child_cwd = override_cwd.clone().unwrap_or_else(|| parent_cwd.clone());
        let now = chrono::Utc::now().timestamp_millis();
        let mut child_meta = parent_meta;
        child_meta.id = child_id.clone();
        child_meta.forked_from = Some(parent_id.clone());
        child_meta.created_at_ms = now;
        child_meta.updated_at_ms = now;
        child_meta.cwd = effective_child_cwd.to_string_lossy().into_owned();
        if let Some(lbl) = worktree_label {
            child_meta.worktree_branch = Some(lbl);
        }
        if let Some(ref wt_cwd) = override_cwd {
            child_meta.worktree_path = Some(wt_cwd.to_string_lossy().into_owned());
        }

        let fork_opts = ForkSessionOptions {
            point_id: point_id.map(str::to_owned),
            new_session_id: Some(child_id.clone()),
            metadata: Some(child_meta.to_metadata_value()),
        };

        if let Some(ref parent_state) = open_parent {
            // In-place quiescent fork via parent's live AgentServer: parent stays open & live!
            let forked_session = parent_state
                .server
                .fork_session(&parent_id, fork_opts)
                .await
                .map_err(|err| map_runtime_storage_error(&parent_id, err))?;
            // Release only the temporary forked child handle so `load_session(&child_id)` opens
            // the child with its own dedicated server, gate, hooks, and overlay.
            forked_session.close().await;
        } else {
            let maint_server = self.get_or_init_maintenance_server()?;
            let forked_session = maint_server
                .fork_session(&parent_id, fork_opts)
                .await
                .map_err(|err| map_runtime_storage_error(&parent_id, err))?;
            forked_session.close().await;
        }


        let snap = self.load_session(&child_id).await?;

        // Inherit parent's host-only `SessionOverlay` entries (`skills`, `hooks`) AND any
        // remaining `OverrideScope::Memory` entries into the forked child session.
        // Note: `OverrideScope::Session` entries (MCP servers/tools & core tools) are already
        // preserved natively inside the forked Solaris journal and rehydrated by `load_session`.
        let inherited_memory = inherited_memory.map(|mut memory| {
            memory.tools.remove(GET_GOAL_TOOL_NAME);
            memory
        });
        let has_mem_overrides = inherited_memory.as_ref().is_some_and(|m| {
            !m.tool_groups.is_empty() || !m.tools.is_empty()
        });
        if (!inherited_overlay.skills.is_empty()
            || !inherited_overlay.hooks.is_empty()
            || has_mem_overrides)
            && let Ok(child_state) = self.session_state(Some(&child_id)).await
        {
            {
                let mut child_ov = child_state.overlay.write();
                child_ov.skills = inherited_overlay.skills.clone();
                child_ov.hooks = inherited_overlay.hooks.clone();
                child_state.hooks.apply_session_overlay(&child_ov);
            }

            if let Some(mem) = inherited_memory {
                let mut mem_patch = SessionOverridesPatch::new();
                for (g, st) in mem.tool_groups {
                    mem_patch = mem_patch.with_group(g, st);
                }
                for (t, st) in mem.tools {
                    mem_patch = mem_patch.with_tool(t, st);
                }
                if !mem_patch.tool_groups.is_empty() || !mem_patch.tools.is_empty() {
                    let _ = child_state
                        .session
                        .set_overrides(mem_patch, OverrideScope::Memory)
                        .await;
                }
            }
            if !inherited_overlay.skills.is_empty() {
                let _ = self.refresh_active_skills_surface(&child_state).await;
            }
        }

        Ok(snap)
    }

    /// Rewind the Solaris conversation timeline back to `point_id` while leaving workspace files untouched.
    pub async fn rewind_session(
        self: &Arc<Self>,
        point_id: &str,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        self.rewind_session_for(None, point_id).await
    }

    /// Resolve prompts only when the picker opens. Control snapshots stay body-free.
    pub async fn read_rewind_points_for(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Vec<RewindPointInfo>> {
        let state = self.session_state(Some(session_id)).await?;
        tokio::task::spawn_blocking(move || read_rewind_points(&state.session)).await?
    }

    /// Fetch the original text before removing it from this branch. The SDK checks
    /// the picker's branch and head atomically with the rewind.
    pub async fn rewind_prompt_for(
        self: &Arc<Self>,
        session_id: &str,
        point: &RewindPointInfo,
    ) -> anyhow::Result<(HistoryMeta, String)> {
        let page = self
            .read_messages_page(
                session_id,
                "main",
                HistoryPageQuery::Around {
                    target_index: point.message_index,
                    before: 0,
                    after: 0,
                },
                None,
            )
            .await?;
        let prompt = page
            .messages
            .into_iter()
            .find(|m| m.index == point.message_index && m.role == "user")
            .ok_or_else(|| anyhow::anyhow!("Selected prompt no longer exists"))?;
        let snapshot = self
            .rewind_session_for_at_head(
                Some(session_id),
                &point.point_id,
                Some((&point.branch_id, &point.head)),
                true,
            )
            .await?;
        Ok((snapshot.history, prompt.text))
    }

    /// Rewind the Solaris conversation timeline for `session_id` (or the focused session when `None`)
    /// back to `point_id`, leaving all workspace files on disk untouched.
    pub async fn rewind_session_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        point_id: &str,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        self.rewind_session_for_at_head(session_id, point_id, None, true)
            .await
    }

    pub(crate) async fn rewind_session_for_at_head(
        self: &Arc<Self>,
        session_id: Option<&str>,
        point_id: &str,
        expected_head: Option<(&str, &str)>,
        clear_draft_queue: bool,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let state = self.session_state(session_id).await?;
        if is_root_conversation_active(&state.session) {
            anyhow::bail!("Cannot rewind while a turn is active; cancel the active turn first.");
        }

        state
            .session
            .rewind(point_id, expected_head, None)
            .await
            .map_err(|e| anyhow::anyhow!("rewind failed ({}): {e}", e.code))?;
        state.recap_gate.bump_epoch();

        // Reconstruct branch-scoped Plan state so abandoned-branch approvals/reviews never leak
        // across `/rewind`.
        let reconstructed_plan = reconstruct_retained_plan_state(&state.session);
        let next_plan_approved = reconstructed_plan
            .as_ref()
            .and_then(|plan| plan.approved)
            .unwrap_or(false);
        *state.gate.retained_plan.write() = reconstructed_plan;
        *state.gate.pending_plan_review.lock() = None;
        *state.plan_approved.write() = next_plan_approved;

        sync_main_binding_into_state(&state, &self.event_tx.scoped(&state.session_id)).await;

        if clear_draft_queue {
            let had_drafts = {
                let mut q = state.draft_queue.write();
                let non_empty = !q.is_empty();
                q.clear();
                non_empty
            };
            if had_drafts {
                let _ = self
                    .event_tx
                    .send_for(&state.session_id, RuntimeEvent::QueueUpdated(Vec::new()));
            }
        }

        let current_totals = read_goal_usage_totals(&state.session);
        let clamped_goal = {
            let mut guard = state.goal.write();
            if let Some(ref mut goal) = *guard
                && (goal.baseline_tokens > current_totals.total_tokens
                    || goal.baseline_usage.total_tokens > current_totals.total_tokens
                    || goal.baseline_usage.input_cache_hit_tokens
                        > current_totals.input_cache_hit_tokens
                    || goal.baseline_usage.input_cache_miss_tokens
                        > current_totals.input_cache_miss_tokens
                    || goal.baseline_usage.input_unclassified_tokens
                        > current_totals.input_unclassified_tokens
                    || goal.baseline_usage.output_tokens > current_totals.output_tokens)
            {
                goal.baseline_usage.input_cache_hit_tokens = goal
                    .baseline_usage
                    .input_cache_hit_tokens
                    .min(current_totals.input_cache_hit_tokens);
                goal.baseline_usage.input_cache_miss_tokens = goal
                    .baseline_usage
                    .input_cache_miss_tokens
                    .min(current_totals.input_cache_miss_tokens);
                goal.baseline_usage.input_unclassified_tokens = goal
                    .baseline_usage
                    .input_unclassified_tokens
                    .min(current_totals.input_unclassified_tokens);
                goal.baseline_usage.output_tokens = goal
                    .baseline_usage
                    .output_tokens
                    .min(current_totals.output_tokens);
                goal.baseline_usage.total_tokens = goal
                    .baseline_usage
                    .total_tokens
                    .min(current_totals.total_tokens);
                goal.baseline_tokens = goal.baseline_usage.total_tokens;
                goal.record_session_usage(&current_totals);
                Some(goal.clone())
            } else {
                None
            }
        };
        if let Some(updated_goal) = clamped_goal {
            let meta_snapshot = {
                let mut meta = state.meta.write();
                meta.goal_state = Some(updated_goal.clone());
                meta.updated_at_ms = chrono::Utc::now().timestamp_millis();
                meta.clone()
            };
            persist_session_metadata(&state.session, &meta_snapshot).await;
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::GoalUpdated(Some(updated_goal)),
            );
        }

        // Rehydrate branch-scoped `OverrideScope::Session` overrides after conversation rewind and
        // reconcile `McpPool` connections so re-enabled/disabled servers match the target branch state.
        if let Ok(ov_view) = state.session.overrides() {
            let known_tools: Vec<(String, String)> = self
                .mcp_pool
                .list_servers_now()
                .into_iter()
                .flat_map(|s| s.tools.into_iter().map(|t| (t.server_name, t.tool_name)))
                .collect();
            let disk_mcp = self.config.read().mcp_servers.clone();
            state
                .overlay
                .write()
                .rehydrate_from_session_overrides(&ov_view.session, &disk_mcp, &known_tools);
            self.sync_mcp_servers_background(&state.cwd).await;
            self.reconcile_all_mcp_groups_into_active().await;
        }

        let snap = build_runtime_snapshot(&state, &self.config.read());
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::Snapshot(Box::new(snap.clone())));
        Ok(snap)
    }

    pub async fn active_session_id(&self) -> Option<String> {
        self.active_state().await.map(|s| s.session_id.clone())
    }

    pub async fn is_session_open(&self, session_id: &str) -> bool {
        self.pool.lock().await.sessions.contains_key(session_id)
    }

    pub async fn is_session_busy(&self, session_id: &str) -> bool {
        let state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        state.is_some_and(|s| is_root_conversation_active(&s.session))
    }

    /// Resolve either an open root session ID (yielding `conversation_id = "main"`) or a child
    /// `conversation_id` belonging to any open session in the pool.
    pub(super) async fn resolve_session_and_conversation(
        &self,
        session_id: Option<&str>,
    ) -> Option<(Arc<ActiveSessionState>, String)> {
        if let Ok(state) = self.session_state(session_id).await {
            return Some((state, "main".to_owned()));
        }
        let cid = session_id?;
        let states: Vec<Arc<ActiveSessionState>> = {
            let guard = self.pool.lock().await;
            guard.sessions.values().cloned().collect()
        };
        for state in states {
            if let Ok(convs) = state.session.conversations().list()
                && convs
                    .iter()
                    .any(|c| c.get("conversationId").and_then(Value::as_str) == Some(cid))
            {
                return Some((state, cid.to_owned()));
            }
        }
        None
    }

    /// Return all session IDs currently open in the multi-session pool.
    pub async fn open_session_ids(&self) -> Vec<String> {
        self.pool.lock().await.sessions.keys().cloned().collect()
    }

    /// Switch focus to an already-open session in the controller pool without closing others.
    pub async fn focus_session(&self, session_id: &str) -> anyhow::Result<()> {
        let mut guard = self.pool.lock().await;
        if !guard.sessions.contains_key(session_id) {
            anyhow::bail!("session '{session_id}' is not open in runtime");
        }
        guard.focused_id = Some(session_id.to_owned());
        Ok(())
    }

    /// Restore the workspace checkout to the session's recorded `git_head` (for `--restore-code`).
    pub async fn restore_session_code(&self) -> anyhow::Result<Option<String>> {
        let state = self.require_active().await?;
        let Some(target_sha) = state.meta.read().git_head.clone() else {
            return Ok(None);
        };
        let cwd = state.cwd.clone();
        let sha_clone = target_sha.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            let status = std::process::Command::new("git")
                .current_dir(&cwd)
                .args(["status", "--porcelain"])
                .output()?;
            if !status.status.success() {
                anyhow::bail!("git status failed in {}", cwd.display());
            }
            if !String::from_utf8_lossy(&status.stdout).trim().is_empty() {
                anyhow::bail!(
                    "cannot --restore-code to {sha_clone}: working tree has uncommitted changes"
                );
            }
            let checkout = std::process::Command::new("git")
                .current_dir(&cwd)
                .args(["checkout", &sha_clone])
                .output()?;
            if !checkout.status.success() {
                anyhow::bail!(
                    "git checkout {sha_clone} failed: {}",
                    String::from_utf8_lossy(&checkout.stderr).trim()
                );
            }
            Ok(())
        })
        .await??;
        Ok(Some(target_sha))
    }

    pub(super) async fn teardown_session_state(&self, state: Arc<ActiveSessionState>, reason: &str) {
        state.scheduler_bridge_cancel.cancel();
        if let Some(handle) = state.watch_task.lock().take() {
            handle.abort();
        }
        state.interaction_task.abort();
        state.notif_task.abort();
        state.goal_task.abort();
        state.scheduler_bridge_task.abort();
        if let Some(mut srv) = state.trajectory_server.lock().await.take() {
            srv.stop();
        }
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            state.hooks.notify_session_end(&state.session_id, reason),
        )
        .await;
        state.session.close().await;
        state.server.close().await;
    }

    /// Cleanly close a specific open session in the pool and release its `.lock` without closing
    /// peer open sessions.
    pub async fn close_session(&self, session_id: &str, reason: &str) {
        let removed = {
            let mut guard = self.pool.lock().await;
            let state = guard.sessions.shift_remove(session_id);
            if guard.focused_id.as_deref() == Some(session_id) {
                guard.focused_id = guard.sessions.keys().next_back().cloned();
            }
            state
        };
        if let Some(state) = removed {
            self.teardown_session_state(state, reason).await;
        }
    }

    /// Cleanly close the currently focused Solaris session and release `$GROW_HOME/state/sessions/<sid>/.lock`.
    pub async fn close_active_session(&self, reason: &str) {
        let focused_id = {
            let guard = self.pool.lock().await;
            guard.focused().map(|s| s.session_id.clone())
        };
        if let Some(sid) = focused_id {
            self.close_session(&sid, reason).await;
        }
    }

    /// Mark this process's exit as a graceful pager suspension: pending
    /// interactions and running turns stay durable instead of being cancelled
    /// by a session close, so `--continue` can recover the waiter.
    pub async fn prepare_suspend_for_exit(&self) {
        self.preserve_sessions_on_shutdown
            .store(true, Ordering::Release);
    }

    pub async fn shutdown(&self) {
        self.bg_cancel.cancel();
        let all_states: Vec<Arc<ActiveSessionState>> = {
            let mut guard = self.pool.lock().await;
            guard.focused_id = None;
            guard.sessions.drain(..).map(|(_, s)| s).collect()
        };
        if self
            .preserve_sessions_on_shutdown
            .load(Ordering::Acquire)
        {
            for state in all_states {
                state.scheduler_bridge_cancel.cancel();
                if let Some(handle) = state.watch_task.lock().take() {
                    handle.abort();
                }
                state.interaction_task.abort();
                state.notif_task.abort();
                state.goal_task.abort();
                state.scheduler_bridge_task.abort();
                if let Some(mut srv) = state.trajectory_server.lock().await.take() {
                    srv.stop();
                }
                // Deliberately do NOT call session.close()/server.close(): their
                // cancellation path would settle pending HITL interactions and
                // active turns before the next process can recover them.
            }
        } else {
            for state in all_states {
                self.teardown_session_state(state, "shutdown").await;
            }
        }
        let maint = self.maintenance_server.lock().take();
        if let Some(srv) = maint {
            srv.close().await;
        }
        self.mcp_pool.shutdown_all().await;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn open_or_create_volume(
        self: &Arc<Self>,
        session_id: String,
        volume_dir: PathBuf,
        cwd: PathBuf,
        worktree_path: Option<PathBuf>,
        mut meta: GrowSessionMeta,
        create_new: bool,
        model_override: Option<String>,
        effort_override: Option<ReasoningEffort>,
        permission_mode_override: Option<PermissionMode>,
        output_schema_override: Option<Value>,
        agent_override: Option<String>,
        cli_agents: Vec<AgentDefinition>,
        cli_tools: Option<Vec<String>>,
        cli_disallowed_tools: Option<Vec<String>>,
        extra_rules: Option<String>,
        max_turns_override: Option<u32>,
        is_non_interactive: bool,
    ) -> anyhow::Result<Arc<ActiveSessionState>> {
        self.ensure_background_services();
        // The reconciler cannot see this session until it joins the pool below.
        let mcp_updates = self.mcp_pool.subscribe();
        let cfg = self.config.read().clone();

        let profile_default_model = cfg
            .default_model
            .clone()
            .filter(|m| cfg.models.contains_key(m))
            .or_else(|| cfg.models.keys().next().cloned())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "no LLM model configured; configure [provider.<id>.models.<slug>] in ~/.grow/config.toml"
                )
            })?;
        let mut selected_model = model_override
            .clone()
            .or_else(|| meta.model.clone())
            .filter(|m| cfg.models.contains_key(m))
            .unwrap_or_else(|| profile_default_model.clone());
        meta.model = Some(selected_model.clone());
        if meta.sandbox_profile.is_none() {
            meta.sandbox_profile = sandbox::configured_profile_name()
                .map(str::to_owned)
                .or_else(|| cfg.sandbox_profile.clone());
        }

        let selected_agent = resolve_initial_primary_agent(
            &cwd,
            &cfg,
            agent_override.as_deref(),
            meta.agent_name.as_deref(),
            &cli_agents,
        )?;
        let selected_agent_name = selected_agent.selector_identity();
        meta.agent_name = Some(selected_agent_name.clone());

        let perm_mode = permission_mode_override.unwrap_or_else(|| {
            if create_new {
                cfg.permission_mode
            } else {
                meta.permission_mode
            }
        });
        meta.permission_mode = perm_mode;
        let hooks = Arc::new(RuntimeHooks::load_for_cwd_in(&cwd, &self.grow_home));
        let overlay = Arc::new(RwLock::new(SessionOverlay::default()));
        let draft_queue = Arc::new(RwLock::new(DraftQueue::default()));
        let goal = Arc::new(RwLock::new(meta.goal_state.clone()));
        let project_trusted = is_folder_trusted(&cwd);
        let context_window_tokens = cfg.models.get(&selected_model).map(|m| m.context_window);

        // Host/tool files reside strictly outside the pure engine volume (`state/session-files/<id>/`).
        let session_files_dir = session_files_dir_in(&self.grow_home, &session_id)?;

        let gate = LiveToolGateState::new(
            perm_mode,
            cfg.subagent_permission_mode,
            cfg.permission_rules.clone(),
            cfg.classifier_model.clone(),
        );
        gate.set_goal_verify_completion(cfg.goal_verify_completion);
        gate.set_combine_queued_prompts(cfg.combine_queued_prompts);
        for (child_cid, child_title) in &meta.child_titles {
            gate.record_child_title(child_cid.clone(), child_title.clone());
        }

        let session_event_tx = self.event_tx.scoped(&session_id);
        let built_tools = build_session_toolset(
            &cwd,
            &session_files_dir,
            &session_id,
            &cfg,
            project_trusted,
            context_window_tokens,
            Arc::clone(&hooks),
            Arc::clone(&gate),
        )
        .await?;

        let core_tool_names_set: HashSet<String> =
            built_tools.all_tool_names.iter().cloned().collect();
        let initial_mcp_tool_groups = build_initial_mcp_tool_groups(
            &cfg,
            &overlay.read(),
            &self.mcp_pool,
            &cwd,
            &hooks,
            &gate,
            &core_tool_names_set,
        );

        let template_renderer = built_tools
            .agent
            .tool_bridge()
            .template_renderer_snapshot()
            .await
            .unwrap_or_else(|| TemplateRenderer::new(Default::default(), Default::default()));

        let live_models = Arc::new(RwLock::new(cfg.models.clone()));
        let known_credentials = Arc::new(RwLock::new(cfg.models.clone()));
        let provider_defaults = cfg.provider_default_groups();
        let providers = build_runtime_providers(&cfg.models, &provider_defaults);
        let cache_key = cli_agents.is_empty().then(|| PromptCatalogCacheKey {
            cwd: cwd.clone(),
            config_revision: self.config_revision.load(Ordering::Acquire),
            is_non_interactive,
            selected_agent_identity: selected_agent_name.clone(),
            extra_rules: extra_rules.clone(),
        });
        let cached_catalog = cache_key.as_ref().and_then(|key| {
            let guard = self.prompt_catalog_cache.read();
            guard
                .as_ref()
                .filter(|entry| &entry.key == key)
                .map(|entry| entry.catalog.clone())
        });
        let prompt_catalog = if let Some(catalog) = cached_catalog {
            catalog
        } else {
            let built = build_session_prompt_catalog_in(
                &self.grow_home,
                &cwd,
                &cfg,
                template_renderer,
                is_non_interactive,
                &cli_agents,
                Some(&selected_agent),
                extra_rules.as_deref(),
            )
            .await;
            if let Some(key) = cache_key {
                *self.prompt_catalog_cache.write() = Some(CachedPromptCatalog {
                    key,
                    catalog: built.clone(),
                });
            }
            built
        };

        let default_root_agent = prompt_catalog
            .agent_defs
            .iter()
            .find(|d| d.name == "grow")
            .cloned()
            .unwrap_or_else(AgentDefinition::default_grow_build);

        let behavior = meta.behavior;
        let mut effective_effort = effort_override.or(meta.reasoning_effort);
        if effective_effort.is_none()
            && let Some(agent_eff) = selected_agent.effort
        {
            let eff_str: &'static str = agent_eff.into();
            if let Some(parsed) = parse_reasoning_effort(eff_str)
                && cfg
                    .models
                    .get(&selected_model)
                    .is_some_and(|m| m.reasoning_efforts.contains(&parsed))
            {
                effective_effort = Some(parsed);
            }
        }
        meta.reasoning_effort = effective_effort;
        let shared_meta = Arc::new(RwLock::new(meta));

        let subagent_entries = Arc::new(RwLock::new(prompt_catalog.subagent_entries));

        // Register enabled skills directly on the Solaris server surface (zero `_skills/` disk I/O).
        let (skill_defs, skills_knowledge) =
            build_skills_surface(&prompt_catalog.available_skills);

        // Keep Profile("grow") deterministic from `(cfg, cwd)` so `implementationHash` stays
        // invariant across `switch_agent`, `switch_model`, `switch_behavior`, `fork_session`,
        // `load_session`, and `rewind_session`; per-session overrides bind via Solaris `Directive`.
        let profiles = build_runtime_profiles(
            &default_root_agent.name,
            prompt_catalog.primary_presets.clone(),
            &subagent_entries.read(),
            &profile_default_model,
            &cfg,
            &cfg.models,
            &built_tools.all_tool_names,
            &built_tools.read_only_tool_names,
            &built_tools.serial_tool_names,
            cli_tools.as_deref(),
            cli_disallowed_tools.as_deref(),
            output_schema_override.clone(),
            skills_knowledge.clone(),
            max_turns_override,
            Arc::clone(&hooks),
            Arc::clone(&draft_queue),
            Arc::clone(&goal),
            Arc::clone(&shared_meta),
            Arc::clone(&gate),
            session_event_tx.clone(),
        )?;

        let models_for_creds = Arc::clone(&known_credentials);
        let cred_resolver: solaris_agent::CredentialResolverFn =
            Arc::new(move |cred_ref: String| {
                let models = models_for_creds.read().clone();
                Box::pin(async move {
                    if let Some(entry) = models.get(&cred_ref) {
                        if let Some(key) = entry.effective_api_key() {
                            return Ok(key);
                        }
                        if is_loopback_base_url(&entry.base_url) {
                            return Ok("local-no-key".to_owned());
                        }
                    }
                    let prefix = format!("{cred_ref}/");
                    for (k, entry) in &models {
                        if k.starts_with(&prefix) {
                            if let Some(key) = entry.effective_api_key() {
                                return Ok(key);
                            }
                            if is_loopback_base_url(&entry.base_url) {
                                return Ok("local-no-key".to_owned());
                            }
                        }
                    }
                    Err(solaris_agent::Error::new("missing-credential", 401)
                        .with_details(json!({ "credentialRef": cred_ref })))
                })
            });

        let spawn_resolver = build_spawn_resolver(
            session_id.clone(),
            cwd.clone(),
            Arc::clone(&self.config),
            Arc::clone(&live_models),
            Arc::clone(&subagent_entries),
        );

        let sessions_root = sessions_root_in(&self.grow_home);
        let mut srv_opts = AgentServerOptions::new(sessions_root, profiles, providers)
            .with_storage(grow_storage_options())
            .with_skills(skill_defs)
            .with_watch(
                WatchServerOptions::new()
                    .with_max_queue_items(GROW_WATCH_MAX_QUEUE_ITEMS)
                    .with_max_queue_bytes(GROW_WATCH_MAX_QUEUE_BYTES)
                    .with_coalesce_deltas(true),
            )
            .with_binding_fallback(build_binding_fallback_policy(Arc::clone(&self.config)))
            .with_model_error_policy(build_model_error_policy(Arc::clone(&gate)));
        srv_opts.registered_tools = built_tools.registered_tools;
        srv_opts.tool_groups = initial_mcp_tool_groups;
        srv_opts.resolve_credential = Some(cred_resolver);
        srv_opts.resolve_spawn = Some(spawn_resolver);
        srv_opts.protocol = self.protocol_override.clone();

        let server = Arc::new(
            create_agent_server(srv_opts)
                .map_err(|e| anyhow::anyhow!("create_agent_server failed ({}): {e}", e.code))?,
        );

        let session = if create_new {
            let mut create_opts = CreateSessionOptions::new(DEFAULT_ROOT_PROFILE_ID);
            create_opts.session_id = Some(session_id.clone());
            create_opts.metadata = Some(shared_meta.read().to_metadata_value());
            let s = server
                .create_session(create_opts)
                .await
                .map_err(|e| map_runtime_storage_error(&session_id, e))?;
            sync_goal_read_availability(&s, &goal).await?;

            let mut init_directives = Vec::new();
            if selected_model != profile_default_model {
                init_directives.push(json!({"type": "model", "model": selected_model}));
            }
            if let Some(eff) = effective_effort {
                init_directives.push(json!({"type": "effort", "effort": eff.as_str()}));
            }
            let needs_custom_agent_or_behavior =
                selected_agent.name != default_root_agent.name || behavior != BehaviorId::Normal;
            let initial_tools = apply_cli_tool_clamps(
                effective_tools_for_agent_and_behavior(
                    &built_tools.all_tool_names,
                    &built_tools.read_only_tool_names,
                    &selected_agent,
                    behavior,
                    false,
                ),
                cli_tools.as_deref(),
                cli_disallowed_tools.as_deref(),
            );
            if needs_custom_agent_or_behavior {
                let pkey = preset_key(&selected_agent.name, behavior);
                if prompt_catalog.primary_presets.contains_key(&pkey) {
                    init_directives.push(json!({"type": "instructions", "preset": pkey}));
                } else {
                    let rendered = if behavior == BehaviorId::Orchestrator {
                        render_orchestrator_system_prompt(
                            &cwd,
                            &subagent_entries.read(),
                            prompt_catalog.agents_md_section.as_deref(),
                            extra_rules.as_deref(),
                            Some(&cfg.models),
                        )
                    } else {
                        render_agent_system_prompt_with_rules(
                            &selected_agent,
                            PromptAudience::Primary,
                            Some(behavior),
                            &cwd,
                            &prompt_catalog.renderer,
                            is_non_interactive,
                            prompt_catalog.agents_md_section.as_deref(),
                            &prompt_catalog.available_skills,
                            extra_rules.as_deref(),
                            Some(&cfg.models),
                        )
                        .await
                    };
                    init_directives.push(json!({"type": "instructions", "instructions": rendered}));
                }
            }
            let tools_val = tools_directive_value(&built_tools.all_tool_names, &initial_tools);
            if !tools_val.is_null() {
                init_directives.push(json!({"type": "tools", "tools": tools_val}));
            }
            if behavior != BehaviorId::Normal {
                init_directives.push(json!({
                    "type": "allowAskUser",
                    "allowAskUser": allow_ask_user_for_behavior(behavior)
                }));
                init_directives.push(json!({
                    "type": "settlePolicy",
                    "preset": settle_preset_for_behavior(behavior)
                }));
            } else if goal
                .read()
                .as_ref()
                .is_some_and(|g| g.status == GoalStatus::Active)
            {
                init_directives.push(json!({"type": "settlePolicy", "preset": "goal"}));
            }
            if !init_directives.is_empty() {
                let mut d_opts = DirectiveOptions::new();
                d_opts.conversation_id = Some("main".to_owned());
                s.directive("followUp", init_directives, d_opts)
                    .await
                    .map_err(|e| anyhow::anyhow!("initial session directive failed ({}): {e}", e.code))?;
            }
            s
        } else {
            let s = server
                .open_session(&session_id)
                .await
                .map_err(|e| map_runtime_storage_error(&session_id, e))?;
            sync_goal_read_availability(&s, &goal).await?;
            // Recover interrupted active turns first so conversations settle to idle/paused
            // before native Solaris v0.20.0 `BindingFallbackPolicy::Custom` rebinding runs.
            let _ = s.recover().await;
            let needs_rebind = s
                .view()
                .ok()
                .and_then(|v| {
                    v.pointer("/implementation/compatible")
                        .and_then(Value::as_bool)
                })
                == Some(false)
                || has_stale_open_binding(&s, &cfg.models);
            if needs_rebind && let Err(rebind_err) = s.rebind(None, None).await {
                tracing::warn!(
                    session_id = %session_id,
                    error = %rebind_err,
                    "session rebind on reopen failed"
                );
            }
            // Synchronize authoritative post-rebind `main` binding back into runtime state & metadata.
            if let Ok(main_rec) = s.conversation("main").and_then(|h| h.record()) {
                if let Some(live_model) = main_rec
                    .pointer("/activeBinding/model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                {
                    selected_model = live_model.to_owned();
                }
                effective_effort = main_rec
                    .pointer("/activeBinding/effort")
                    .and_then(Value::as_str)
                    .and_then(parse_reasoning_effort);
                let mut m = shared_meta.write();
                m.model = Some(selected_model.clone());
                m.reasoning_effort = effective_effort;
            }
            let meta_snap = shared_meta.read().clone();
            persist_session_metadata(&s, &meta_snap).await;
            s
        };

        gate.bind_session(&session);
        gate.bind_steer_context(&draft_queue, session_event_tx.clone());
        if let Some(retained) = reconstruct_retained_plan_state(&session) {
            *gate.retained_plan.write() = Some(retained);
        }
        let initial_plan_approved = gate
            .retained_plan
            .read()
            .as_ref()
            .and_then(|plan| plan.approved)
            .unwrap_or(false);
        // Rehydrate persisted branch-scoped `OverrideScope::Session` overrides (MCP servers,
        // MCP tools, and core built-in tools) so `sync_mcp_servers_background` below immediately
        // connects any disk-disabled MCP server explicitly enabled in this session.
        if let Ok(ov_view) = session.overrides() {
            let known_tools: Vec<(String, String)> = self
                .mcp_pool
                .list_servers_now()
                .into_iter()
                .flat_map(|s| s.tools.into_iter().map(|t| (t.server_name, t.tool_name)))
                .collect();
            overlay.write().rehydrate_from_session_overrides(
                &ov_view.session,
                &cfg.mcp_servers,
                &known_tools,
            );
        }

        // Wire live session tool handles into ToolBridge Resources:
        // 1. GoalRuntimeHandle + GoalMutationAuthorityResource -> `create_goal`/`update_goal`/`get_goal`
        // 2. Existing SchedulerHandle (spawned by `FinalizedToolset` inside `built_tools.agent`) +
        //    SubagentEventSender + SessionIdResource -> `scheduler_create`/`list`/`delete` (`/loop`)
        let shared_resources = built_tools.agent.tool_bridge().shared_resources().await;
        let (goal_tx, goal_rx) = mpsc::unbounded_channel::<GoalCommand>();
        let (sub_tx, sub_rx) = mpsc::unbounded_channel::<SubagentEvent>();
        let scheduler_bridge_cancel = CancellationToken::new();

        let scheduler_handle = {
            let mut res = shared_resources.lock().await;
            res.insert(GoalRuntimeHandle(goal_tx));
            res.insert(GoalMutationAuthorityResource(Some(GoalMutationAuthority {
                prompt_id: session_id.clone(),
                prompt_index: 0,
                control_revision: 0,
                goal: None,
            })));
            res.insert(SubagentEventSender(sub_tx));
            res.insert(SessionIdResource(session_id.clone()));
            res.get::<SchedulerHandle>().cloned()
        };

        let shared_behavior = Arc::new(RwLock::new(behavior));
        let behavior_availability_revision = Arc::new(AtomicU64::new(0));
        let publish_availability: Arc<dyn Fn() + Send + Sync> = {
            let rev = Arc::clone(&behavior_availability_revision);
            let beh = Arc::clone(&shared_behavior);
            let sess = Arc::clone(&session);
            let tx = session_event_tx.clone();
            Arc::new(move || {
                let avail = next_behavior_availability(&rev, &beh, &sess);
                let _ = tx.send(RuntimeEvent::BehaviorAvailabilityChanged(avail));
            })
        };

        let initial_title_claimed = {
            let m = shared_meta.read();
            m.manual_title || usable_title_str(m.title.as_deref()).is_some()
        };
        let title_generation_claimed = Arc::new(AtomicBool::new(initial_title_claimed));
        let title_persist_mutex = Arc::new(AsyncMutex::new(()));

        let goal_task = spawn_goal_command_driver(
            goal_rx,
            session_id.clone(),
            Arc::clone(&session),
            Arc::clone(&goal),
            Arc::clone(&shared_behavior),
            Arc::clone(&shared_meta),
            Arc::clone(&title_generation_claimed),
            Arc::clone(&title_persist_mutex),
            Arc::clone(&self.config),
            session_event_tx.clone(),
            Arc::clone(&publish_availability),
        );
        let scheduler_bridge_task =
            spawn_scheduler_subagent_bridge(sub_rx, scheduler_bridge_cancel.clone());

        // Run non-blocking `SessionStart` hooks asynchronously so slow user scripts never delay
        // session open/load readiness.
        {
            let hooks_bg = Arc::clone(&hooks);
            let sid_bg = session_id.clone();
            let source_bg = if create_new { "new" } else { "resume" };
            let model_bg = selected_model.clone();
            tokio::spawn(async move {
                hooks_bg
                    .notify_session_start(&sid_bg, source_bg, Some(&model_bg))
                    .await;
            });
        }

        let initial_last_turn_ms = if !create_new
            && collect_message_summaries(&*session, "main", &["user"], 0)
                .map(|v| !v.is_empty())
                .unwrap_or(false)
        {
            shared_meta.read().updated_at_ms
        } else {
            0
        };
        let initial_last_recap_turn = if create_new {
            0
        } else {
            shared_meta.read().last_recap_main_turn
        };
        let recap_gate = Arc::new(RecapGateState::with_watermark(
            initial_last_turn_ms,
            initial_last_recap_turn,
        ));

        let interaction_task = spawn_interaction_driver(
            Arc::clone(&session),
            session_event_tx.clone(),
            Arc::clone(&publish_availability),
        );
        let notif_task = spawn_tool_notification_pump(
            built_tools.notification_rx,
            Arc::clone(&session),
            Arc::clone(&built_tools.terminal_backend),
            Arc::clone(&gate),
            session_event_tx.clone(),
        );

        let cwd_for_bg = cwd.clone();
        let state = Arc::new(ActiveSessionState {
            session_id,
            volume_dir,
            session_files_dir,
            cwd,
            worktree_path,
            meta: shared_meta,
            server,
            session: Arc::clone(&session),
            gate: Arc::clone(&gate),
            hooks,
            overlay,
            live_models,
            known_credentials,
            draft_queue: Arc::clone(&draft_queue),
            goal: Arc::clone(&goal),
            behavior: shared_behavior,
            behavior_availability_revision,
            plan_approved: RwLock::new(initial_plan_approved),
            deferred_turn_id: parking_lot::Mutex::new(None),
            current_model: RwLock::new(selected_model),
            current_effort: RwLock::new(effective_effort),
            active_agent: RwLock::new(selected_agent),
            agent_defs: RwLock::new(prompt_catalog.agent_defs),
            primary_presets: RwLock::new(prompt_catalog.primary_presets),
            subagent_entries,
            agents_md_section: RwLock::new(prompt_catalog.agents_md_section),
            available_skills: RwLock::new(prompt_catalog.available_skills),
            template_renderer: prompt_catalog.renderer,
            is_non_interactive,
            cli_agents,
            cli_tools,
            cli_disallowed_tools,
            extra_rules,
            output_schema: output_schema_override,
            max_turns_override,
            all_tool_names: built_tools.all_tool_names,
            core_tool_names_set,
            read_only_tool_names: built_tools.read_only_tool_names,
            serial_tool_names: built_tools.serial_tool_names,
            terminal_backend: built_tools.terminal_backend,
            _local_agent: built_tools.agent,
            scheduler_handle,
            scheduler_bridge_cancel,
            trajectory_server: AsyncMutex::new(None),
            title_generation_claimed,
            title_persist_mutex,
            recap_gate: Arc::clone(&recap_gate),
            prompt_submission: AsyncMutex::new(()),
            control_mutex: AsyncMutex::new(()),
            pending_controls: parking_lot::Mutex::new(PendingControlUpdates::default()),
            control_watermarks: parking_lot::Mutex::new(ControlWatermarks::default()),
            watch_task: parking_lot::Mutex::new(None),
            interaction_task,
            notif_task,
            goal_task,
            scheduler_bridge_task,
        });

        let watch_task = spawn_watch_driver(
            Arc::downgrade(&state),
            Arc::downgrade(self),
            session,
            draft_queue,
            goal,
            gate,
            recap_gate,
            session_event_tx,
        );
        *state.watch_task.lock() = Some(watch_task);

        {
            let mut pool = self.pool.lock().await;
            pool.focused_id = Some(state.session_id.clone());
            pool.sessions
                .insert(state.session_id.clone(), Arc::clone(&state));
        }

        // Catch up only this session from the latest snapshots. The initial tool
        // groups predate restored overrides. Sync itself broadcasts progress.
        if !mcp_updates.is_empty() || !state.overlay.read().mcp_tools.is_empty() {
            let _guard = self.reconcile_lock.lock().await;
            let mut names: HashSet<_> = cfg.mcp_servers.keys().cloned().collect();
            names.extend(self.config.read().mcp_servers.keys().cloned());
            self.apply_mcp_groups(std::slice::from_ref(&state), &names, &HashSet::new())
                .await;
        }
        // Handshakes and tools/list run on the pool's independent per-server tasks.
        self.sync_mcp_servers_background(&cwd_for_bg).await;
        let (connected, total, ready) = self.mcp_pool.progress_snapshot();
        let _ = self.event_tx.send(RuntimeEvent::McpInitProgress {
            connected,
            total,
            ready,
        });

        Ok(state)
    }
}
