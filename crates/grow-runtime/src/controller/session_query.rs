//! Read-only session inspection, turn reconciliation, prompt status, history entrypoints, and sideband helpers.

use super::*;

impl RuntimeController {
    pub async fn compact_session(&self, focus: Option<String>) -> anyhow::Result<()> {
        self.compact_session_for(None, focus).await
    }

    pub async fn compact_session_for(
        &self,
        session_id: Option<&str>,
        focus: Option<String>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let compaction_model = self.config.read().compaction_model.clone();
        let opts = CompactOptions {
            focus,
            model: compaction_model,
            ..CompactOptions::default()
        };
        state
            .session
            .compact(Some("main"), Some(opts))
            .await
            .map_err(|e| anyhow::anyhow!("compact failed: {e}"))?;
        Ok(())
    }

    pub async fn ask_btw(&self, question: &str) -> anyhow::Result<String> {
        self.ask_btw_for(None, question).await
    }

    pub async fn ask_btw_for(
        &self,
        session_id: Option<&str>,
        question: &str,
    ) -> anyhow::Result<String> {
        let state = self.session_state(session_id).await?;
        run_btw_probe(&state.session, "main", question, None, None)
            .await
            .map_err(|e| anyhow::anyhow!(e))
    }

    pub async fn session_recap(&self) -> anyhow::Result<String> {
        self.session_recap_for(None).await
    }

    pub async fn session_recap_for(&self, session_id: Option<&str>) -> anyhow::Result<String> {
        Ok(self
            .session_recap_with_options(session_id, false)
            .await?
            .unwrap_or_default())
    }

    /// Generate a session recap with authoritative gating:
    /// - Manual (`auto == false`): requires at least 1 main user turn; single-flight serialized;
    ///   commits the recap turn watermark so a subsequent auto-recap does not immediately duplicate it.
    /// - Automatic (`auto == true`): requires >=3 main turns, strictly more turns than the last
    ///   committed recap, >=3 minutes elapsed since the last completed main turn, single-flight
    ///   serialization, epoch stability across the sideband call, and short-output display check.
    /// Returns `Ok(None)` when suppressed by gates or cancelled by newer user input.
    pub async fn session_recap_with_options(
        &self,
        session_id: Option<&str>,
        auto: bool,
    ) -> anyhow::Result<Option<String>> {
        let state = self.session_state(session_id).await?;
        let recap_epoch = state.recap_gate.epoch();

        let main_turns =
            collect_message_summaries(&*state.session, "main", &["user"], 0)
                .map(|v| v.len())
                .unwrap_or(0);
        let last = state.recap_gate.healed_last_recap_turn(main_turns);
        let last_completed_ms = state.recap_gate.last_turn_completed_at_ms();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let idle_ok = last_completed_ms != 0 && now_ms.saturating_sub(last_completed_ms) >= RECAP_MIN_IDLE_MS;

        if let Err(reason) = recap_gate(main_turns, last, auto, idle_ok) {
            tracing::debug!(auto, main_turns, last, reason, "skipping session recap");
            return Ok(None);
        }

        let Some(_in_flight_guard) = RecapInFlightGuard::try_acquire(&state.recap_gate) else {
            tracing::debug!(auto, main_turns, "skipping session recap: another recap in flight");
            return Ok(None);
        };

        let out = run_session_recap(&state.session, "main", None)
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        if out.summary.is_empty() {
            return Ok(None);
        }

        // New user prompt arrived while generating — drop without advancing the watermark.
        if state.recap_gate.epoch() != recap_epoch {
            tracing::debug!(
                auto,
                recap_epoch,
                current_epoch = state.recap_gate.epoch(),
                "dropping stale session recap after newer user prompt"
            );
            return Ok(None);
        }

        state.recap_gate.commit_recap(main_turns);
        let meta_snap = {
            let mut m = state.meta.write();
            m.last_recap_main_turn = main_turns;
            m.clone()
        };
        persist_session_metadata(&state.session, &meta_snap).await;
        if auto && should_suppress_auto_recap_display(&out.raw, &out.summary) {
            tracing::debug!(
                raw_bytes = out.raw.len(),
                summary_bytes = out.summary.len(),
                "suppressing overly verbose auto recap"
            );
            return Ok(None);
        }
        Ok(Some(out.summary))
    }

    pub async fn start_trajectory_viewer(&self) -> anyhow::Result<String> {
        self.start_trajectory_viewer_for(None).await
    }

    pub async fn start_trajectory_viewer_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<String> {
        let state = self.session_state(session_id).await?;
        let mut guard = state.trajectory_server.lock().await;
        if let Some(ref existing) = *guard {
            return Ok(existing.url.clone());
        }
        let handle = start_trajectory_server(&state.session_id, &state.volume_dir).await?;
        let url = handle.url.clone();
        *guard = Some(handle);
        Ok(url)
    }

    /// Async zero-spawn session enumeration reusing an open or cached maintenance `AgentServer`.
    pub async fn list_sessions_async(
        &self,
        filter_cwd: Option<&Path>,
    ) -> Result<Vec<SessionListEntry>, StorageError> {
        let root = sessions_root_in(&self.grow_home);
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let server = self.shared_readonly_server().await?;
        list_sessions_via_server(&server, &self.grow_home, filter_cwd).await
    }

    /// Async session search reusing an open/cached `AgentServer` and offloading journal scans
    /// to the blocking thread pool.
    pub async fn search_sessions_async(
        &self,
        query: &str,
    ) -> Result<Vec<SessionListEntry>, StorageError> {
        let all = self.list_sessions_async(None).await?;
        let q = query.to_owned();
        if q.trim().is_empty() {
            return Ok(all);
        }
        tokio::task::spawn_blocking(move || search_sessions_from_entries(all, &q))
            .await
            .map_err(|_| StorageError::Backend("search_sessions worker panicked".to_owned()))
    }

    pub fn list_sessions(
        &self,
        filter_cwd: Option<&Path>,
    ) -> Result<Vec<SessionListEntry>, StorageError> {
        let root = sessions_root_in(&self.grow_home);
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let server = self.get_or_init_maintenance_server()?;
        let home = self.grow_home.clone();
        let filter = filter_cwd.map(Path::to_path_buf);
        if tokio::runtime::Handle::try_current().is_err() {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            return rt.block_on(list_sessions_via_server(&server, &home, filter.as_deref()));
        }
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(list_sessions_via_server(&server, &home, filter.as_deref()))
        })
        .join()
        .map_err(|_| StorageError::Backend("list_sessions worker panicked".to_owned()))?
    }

    pub fn search_sessions(&self, query: &str) -> Result<Vec<SessionListEntry>, StorageError> {
        let all = self.list_sessions(None)?;
        Ok(search_sessions_from_entries(all, query))
    }

    /// Lock-free session metadata lookup via Solaris `inspect_session`.
    pub async fn read_session_meta_lockfree(
        &self,
        session_id: &str,
    ) -> Result<GrowSessionMeta, StorageError> {
        {
            let guard = self.pool.lock().await;
            if let Some(state) = guard.sessions.get(session_id) {
                return Ok(state.meta.read().clone());
            }
        }
        let inspector = self
            .inspect_session(session_id)
            .await
            .map_err(|_| StorageError::NotFound(session_id.to_owned()))?;
        let view_res = inspector
            .view()
            .map_err(|e| map_runtime_storage_error(session_id, e));
        inspector.close();
        let view = view_res?;
        GrowSessionMeta::from_session_metadata(
            &view.session_id,
            view.created_at.as_deref(),
            view.updated_at.as_deref(),
            view.metadata.as_ref(),
        )
        .ok_or_else(|| StorageError::NotFound(session_id.to_owned()))
    }

    /// Rename any session (online via `Session::update_metadata` if open in this controller's pool,
    /// or offline under Solaris per-session `.lock` returning `StorageError::VolumeLocked` if held
    /// by another process).
    pub async fn rename_session(&self, session_id: &str, title: &str) -> Result<(), StorageError> {
        let open_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = open_state {
            let _title_guard = state.title_persist_mutex.lock().await;
            let clamped = clamp_utf8_bytes(title, 512);
            let patch = json!({
                "title": clamped,
                "manualTitle": true,
            });
            state
                .session
                .update_metadata(patch, UpdateMetadataOptions::default())
                .await
                .map_err(|e| map_runtime_storage_error(session_id, e))?;
            {
                let mut meta = state.meta.write();
                meta.title = Some(clamped.clone());
                meta.manual_title = true;
                meta.updated_at_ms = chrono::Utc::now().timestamp_millis();
            }
            state
                .title_generation_claimed
                .store(true, Ordering::Release);
            let _ = self.event_tx.send_for(
                session_id,
                RuntimeEvent::SessionTitleUpdated {
                    session_id: session_id.to_owned(),
                    title: clamped,
                    is_manual: true,
                },
            );
            return Ok(());
        }
        rename_session_in(&self.grow_home, session_id, title)
    }

    /// Return full five-dimensional session usage (totals, per-model, per-conversation, per-purpose)
    /// directly from Solaris's zero-pread `Session::usage`.
    pub async fn session_usage_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<SessionUsageResponse> {
        let state = self.session_state(session_id).await?;
        let raw = state
            .session
            .usage(None, None)
            .unwrap_or_else(|_| json!({}));
        Ok(parse_usage_response(&raw))
    }

    /// Atomically delete a session on disk via Solaris `AgentServer::delete_session`
    /// (`StorageLockScope::Session` enforces exclusive ownership without host `.lock` probing).
    pub async fn delete_session(&self, session_id: &str) -> Result<(), StorageError> {
        let other_server = {
            let guard = self.pool.lock().await;
            if guard.sessions.contains_key(session_id) {
                return Err(StorageError::VolumeLocked(session_id.to_owned()));
            }
            guard.sessions.values().next().map(|s| Arc::clone(&s.server))
        };
        let server = match other_server {
            Some(s) => s,
            None => self.get_or_init_maintenance_server()?,
        };
        delete_session_via_server(&server, &self.grow_home, session_id).await
    }

    /// Query authoritative in-process turn/prompt lifecycle status for in-process turn reconciliation.
    /// Accepts either a root session ID (checking `"main"`) or an open child `conversation_id`.
    pub async fn query_prompt_status_for(
        &self,
        session_id: Option<&str>,
        prompt_id: Option<&str>,
    ) -> Option<PromptStatusSnapshot> {
        let (state, target_cid) = self.resolve_session_and_conversation(session_id).await?;
        let turns = state.session.turns(Some(&target_cid)).unwrap_or_default();
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let parse_turn_start_ms = |turn: &Value| -> u64 {
            turn.get("createdAt")
                .and_then(Value::as_str)
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis().max(0) as u64)
                .unwrap_or(now_ms)
        };
        let classify_turn = |turn: &Value| -> Option<PromptStatusSnapshot> {
            match turn.get("status").and_then(Value::as_str) {
                Some("running" | "pending" | "paused") => Some(PromptStatusSnapshot::Running {
                    turn_start_ms: parse_turn_start_ms(turn),
                }),
                Some("completed" | "succeeded") => Some(PromptStatusSnapshot::Terminal {
                    stop_reason: "end_turn".to_owned(),
                    agent_result: None,
                }),
                Some("cancelled") => Some(PromptStatusSnapshot::Terminal {
                    stop_reason: "cancelled".to_owned(),
                    agent_result: None,
                }),
                Some("failed" | "error") => {
                    let code = turn
                        .get("code")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            turn.pointer("/error/code")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        });
                    let agent_result = match code {
                        Some(code) => {
                            let formatted = format_turn_failed_watch_message(turn, code);
                            Some(format_turn_failed_detail(code, &formatted))
                        }
                        None => turn
                            .pointer("/error/message")
                            .and_then(Value::as_str)
                            .and_then(sanitize_upstream_error_message)
                            .or_else(|| {
                                turn.get("error")
                                    .and_then(Value::as_str)
                                    .and_then(sanitize_upstream_error_message)
                            }),
                    };
                    Some(PromptStatusSnapshot::Terminal {
                        stop_reason: "error".to_owned(),
                        agent_result,
                    })
                }
                _ => None,
            }
        };

        if let Some(pid) = prompt_id {
            if let Some(matched) = turns.iter().rev().find(|t| {
                t.get("turnId").and_then(Value::as_str) == Some(pid)
                    || t["requestId"].as_str().is_some_and(|request| {
                        request == pid
                            || parse_prompt_request_id(request).is_some_and(|(_, _, id)| id == pid)
                    })
            }) && let Some(status) = classify_turn(matched)
            {
                return Some(status);
            }
            if target_cid == "main"
                && let Some(pos) = state
                    .draft_queue
                    .read()
                    .snapshot()
                    .items
                    .iter()
                    .position(|item| item.id == pid)
            {
                return Some(PromptStatusSnapshot::Queued { position: pos });
            }
            // Explicit prompt-scoped query: never fall back to unscoped `turns.last()` from a
            // previous completed turn when `pid` has not yet appeared in Solaris or `DraftQueue`.
            return Some(PromptStatusSnapshot::Absent);
        }

        if is_conversation_active(&state.session, &target_cid) {
            let turn_start_ms = turns
                .iter()
                .rev()
                .find(|t| t.get("status").and_then(Value::as_str) == Some("running"))
                .or_else(|| turns.last())
                .map(parse_turn_start_ms)
                .unwrap_or(now_ms);
            return Some(PromptStatusSnapshot::Running { turn_start_ms });
        }

        if let Some(last) = turns.last()
            && let Some(status) = classify_turn(last)
        {
            return Some(status);
        }

        Some(PromptStatusSnapshot::Absent)
    }

    /// Generate a brief ghost-text next-prompt suggestion using Solaris's sideband `probe()`.
    pub async fn suggest_next_prompt(&self, model: Option<String>) -> Option<String> {
        let state = self.active_state().await?;
        let conv = state.session.conversation("main").ok()?;
        let summary = conv
            .message_summaries(
                MessageSummariesOptions::new()
                    .with_limit(1)
                    .with_max_preview_chars(0),
            )
            .ok()?;
        if summary.total_messages == 0 {
            return None;
        }
        let prompt = "Based on the latest exchange, suggest one short, concrete follow-up user \
                      prompt (at most 12 words) that the user is likely to ask next. Reply with \
                      ONLY the raw prompt text (no quotes, no explanation), or empty if none.";
        let val = tokio::time::timeout(
            Duration::from_secs(4),
            conv.probe(prompt, model, None, None),
        )
        .await
        .ok()?
        .ok()??;
        let raw = val
            .as_str()
            .or_else(|| val.get("text").and_then(Value::as_str))?;
        let trimmed = raw.trim().trim_matches('"').trim();
        if trimmed.is_empty() || trimmed.len() > 140 {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    /// Return whether the active session still has detached non-monitor background tasks,
    /// in-flight background completion wakeups, active child conversations, or an active `"main"`
    /// turn (e.g. a wake/summary turn triggered by a child or background command).
    pub async fn has_pending_background_or_root_work(&self) -> bool {
        let Some(state) = self.active_state().await else {
            return false;
        };
        let bg_running = state
            .gate
            .background_tasks
            .read()
            .values()
            .any(|t| t.running && !t.is_monitor);
        let bg_wake_in_flight = state
            .gate
            .pending_bg_wakes
            .load(Ordering::Acquire)
            > 0;
        let child_running = state
            .session
            .conversations()
            .list()
            .ok()
            .is_some_and(|list| {
                list.iter().any(|c| {
                    let cid = c["conversationId"].as_str().unwrap_or("");
                    let lc = c["lifecycle"].as_str().unwrap_or("");
                    cid != "main" && matches!(lc, "running" | "active" | "waiting")
                })
            });
        let root_active = is_root_conversation_active(&state.session);
        bg_running || bg_wake_in_flight || child_running || root_active
    }

    /// Wait for running background bash tasks, non-main child subagents, and any `"main"`
    /// wake/summary turns they trigger to settle, up to `timeout` (used by headless
    /// `--wait-for-background` / `--background-wait-timeout`).
    pub async fn wait_for_background_work(&self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if !self.has_pending_background_or_root_work().await {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn snapshot(&self) -> anyhow::Result<SessionRuntimeSnapshot> {
        self.snapshot_for(None).await
    }

    pub async fn snapshot_for(
        &self,
        session_id: Option<&str>,
    ) -> anyhow::Result<SessionRuntimeSnapshot> {
        let state = self.session_state(session_id).await?;
        Ok(build_runtime_snapshot(&state, &self.config.read()))
    }

    /// Return the latest recorded root (`"main"`) `turnId` in Solaris, used as a pre-submission
    /// baseline watermark so headless lag/`slow-observer` reconciliation never misattributes an
    /// earlier completed turn on `--resume`.
    pub async fn latest_main_turn_id_for(&self, session_id: Option<&str>) -> Option<String> {
        let state = self.session_state(session_id).await.ok()?;
        state
            .session
            .turns(Some("main"))
            .ok()?
            .last()
            .and_then(|t| t.get("turnId").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    /// Inspect authoritative Solaris state for root (`"main"`) turns strictly after
    /// `baseline_turn_id` (or matching `prompt_id`), returning terminal usage, structured output,
    /// and persisted assistant messages when settled so headless recovery never hangs after lag
    /// or `WatchStream` `slow-observer` reconnects.
    pub async fn reconcile_main_turn_for(
        &self,
        session_id: Option<&str>,
        prompt_id: Option<&str>,
        baseline_turn_id: Option<&str>,
        baseline_message_index: Option<u64>,
    ) -> anyhow::Result<MainTurnReconcileState> {
        let state = self.session_state(session_id).await?;
        if is_root_conversation_active(&state.session) || !state.draft_queue.read().is_empty() {
            return Ok(MainTurnReconcileState::Active);
        }
        let turns = state.session.turns(Some("main")).unwrap_or_default();
        let relevant_turns: &[Value] = match baseline_turn_id {
            Some(base) => match turns
                .iter()
                .rposition(|t| t.get("turnId").and_then(Value::as_str) == Some(base))
            {
                Some(pos) => &turns[pos + 1..],
                None => &[],
            },
            None => &turns[..],
        };
        let target = relevant_turns.last().or_else(|| {
            let pid = prompt_id?;
            turns.iter().rev().find(|t| {
                t.get("turnId").and_then(Value::as_str) == Some(pid)
                    || t["requestId"].as_str().is_some_and(|request| {
                        request == pid
                            || parse_prompt_request_id(request).is_some_and(|(_, _, id)| id == pid)
                    })
            })
        });
        let Some(turn) = target else {
            return Ok(MainTurnReconcileState::Active);
        };
        let status = turn
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if matches!(status, "running" | "pending" | "paused" | "") {
            return Ok(MainTurnReconcileState::Active);
        }
        let turn_id = turn
            .get("turnId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match status {
            "completed" | "succeeded" => {
                let usage = read_prompt_usage(&state.session, Some("main"), Some(&turn_id));
                let structured_output = turn.get("output").filter(|v| !v.is_null()).cloned();
                let sid = state.session_id.clone();
                let assistant_messages = tokio::task::spawn_blocking({
                    let state = Arc::clone(&state);
                    move || -> anyhow::Result<Vec<TranscriptMessage>> {
                        let mut collected = Vec::new();
                        let mut cursor = baseline_message_index;
                        for _ in 0..16 {
                            let query = match cursor {
                                Some(after_index) => HistoryPageQuery::After {
                                    after_index,
                                    limit: 256,
                                },
                                None => HistoryPageQuery::Latest { limit: 256 },
                            };
                            let page = read_messages_page_indexed(
                                &*state.session,
                                &sid,
                                "main",
                                query,
                                None,
                                Some(&state.gate),
                            )?;
                            let has_newer = page.has_newer;
                            let next_cursor = page.newest_index;
                            for msg in page.messages {
                                if msg.role == "assistant" && !msg.synthetic {
                                    collected.push(msg);
                                }
                            }
                            if !has_newer || next_cursor.is_none() || next_cursor == cursor {
                                break;
                            }
                            cursor = next_cursor;
                        }
                        Ok(collected)
                    }
                })
                .await??;
                Ok(MainTurnReconcileState::Completed(Box::new(
                    ReconciledCompletedTurn {
                        turn_id,
                        usage,
                        structured_output,
                        assistant_messages,
                    },
                )))
            }
            "cancelled" => {
                let usage = read_prompt_usage(&state.session, Some("main"), Some(&turn_id));
                Ok(MainTurnReconcileState::Cancelled(Box::new(
                    ReconciledCancelledTurn { turn_id, usage },
                )))
            }
            "failed" | "error" => {
                let code = turn
                    .get("code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        turn.pointer("/error/code")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("turn-failed")
                    .to_owned();
                let raw_diag = if matches!(
                    code.as_str(),
                    "turn-step-limit"
                        | "turn-model-limit"
                        | "turn-tool-limit"
                        | "turn-duration-exceeded"
                ) {
                    None
                } else {
                    state.gate.take_turn_error_diag("main", &turn_id)
                };
                let base_msg = format_turn_failed_watch_message(turn, &code);
                let message = append_request_id_diagnostic(base_msg, raw_diag);
                let usage = read_prompt_usage(&state.session, Some("main"), None);
                Ok(MainTurnReconcileState::Failed(Box::new(
                    ReconciledFailedTurn {
                        turn_id,
                        code,
                        message,
                        usage,
                    },
                )))
            }
            _ => Ok(MainTurnReconcileState::Active),
        }
    }

    pub async fn wait_until_idle(&self, timeout: Option<Duration>) -> anyhow::Result<()> {
        self.wait_until_idle_for(None, timeout).await
    }

    pub async fn wait_until_idle_for(
        &self,
        session_id: Option<&str>,
        timeout: Option<Duration>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        state
            .session
            .when_idle(timeout)
            .await
            .map_err(|e| anyhow::anyhow!("when_idle failed: {e}"))
    }

    /// Open a 100% lock-free, point-in-time read-only [`SessionInspector`] over any persisted
    /// session in `$GROW_HOME/state/sessions/` (works even while another process holds the write lock).
    pub async fn inspect_session(&self, session_id: &str) -> anyhow::Result<SessionInspector> {
        let server = self
            .shared_readonly_server()
            .await
            .map_err(|e| anyhow::anyhow!("open readonly server failed: {e}"))?;
        server
            .inspect_session(session_id)
            .await
            .map_err(|e| anyhow::anyhow!("inspect_session({session_id}) failed ({}): {e}", e.code))
    }

    /// Enumerate all persisted sessions in `$GROW_HOME/state/sessions/` via Solaris `v0.10.0`
    /// fault-tolerant O(1) `list_session_summaries()` (zero write locks, zero disk mutation).
    pub async fn list_session_summaries(&self) -> anyhow::Result<Vec<SessionSummary>> {
        let server = self
            .shared_readonly_server()
            .await
            .map_err(|e| anyhow::anyhow!("open readonly server failed: {e}"))?;
        server
            .list_session_summaries()
            .await
            .map_err(|e| anyhow::anyhow!("list_session_summaries failed ({}): {e}", e.code))
    }

    /// Read a paginated transcript slice for `session_id` + `conversation_id` (`"main"` or child
    /// subagent conversation ID) via Solaris `v0.10.0` indexed `message_summaries` +
    /// `messages_page`. Serves directly from live `Session` when open in the pool, and falls back
    /// to a 100% lock-free `SessionInspector` (`AgentServer::inspect_session`) when closed/offline.
    pub async fn read_messages_page(
        &self,
        session_id: &str,
        conversation_id: &str,
        query: HistoryPageQuery,
        max_bytes: Option<usize>,
    ) -> anyhow::Result<HistoryPage> {
        let live_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = live_state {
            let sid = session_id.to_owned();
            let cid = conversation_id.to_owned();
            return tokio::task::spawn_blocking(move || {
                read_messages_page_indexed(
                    &*state.session,
                    &sid,
                    &cid,
                    query,
                    max_bytes,
                    Some(&state.gate),
                )
            })
            .await?;
        }
        let inspector = self.inspect_session(session_id).await?;
        let sid = session_id.to_owned();
        let cid = conversation_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let res = read_messages_page_indexed(&inspector, &sid, &cid, query, max_bytes, None);
            inspector.close();
            res
        })
        .await?
    }

    /// Return the lightweight turn catalog (non-synthetic user prompts + message indices + bounded
    /// previews) via Solaris `v0.10.0` zero-body-pread `message_summaries`.
    pub async fn read_timeline_catalog(
        &self,
        session_id: &str,
        conversation_id: &str,
    ) -> anyhow::Result<Vec<TimelineCatalogEntry>> {
        let live_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = live_state {
            let cid = conversation_id.to_owned();
            return tokio::task::spawn_blocking(move || {
                read_timeline_catalog_indexed(&*state.session, &cid)
            })
            .await?;
        }
        let inspector = self.inspect_session(session_id).await?;
        let cid = conversation_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let res = read_timeline_catalog_indexed(&inspector, &cid);
            inspector.close();
            res
        })
        .await?
    }

    /// Return non-synthetic user prompt strings from `"main"` for Up/Down composer prompt recall.
    /// Zero `journal.jsonl` body `pread`s for prompts `<= 512` chars; targeted single-message
    /// `messages_page` read only when a prompt exceeds the 512-char summary preview.
    pub async fn read_prompt_history(&self, session_id: &str) -> anyhow::Result<Vec<String>> {
        let live_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = live_state {
            return tokio::task::spawn_blocking(move || read_prompt_history_indexed(&*state.session))
                .await?;
        }
        let inspector = self.inspect_session(session_id).await?;
        tokio::task::spawn_blocking(move || {
            let res = read_prompt_history_indexed(&inspector);
            inspector.close();
            res
        })
        .await?
    }

    /// Return all non-tool transcript messages with paired tool results (for full transcript
    /// export / explicit complete-transcript reads) via chunked Solaris `v0.10.0` `messages_page`.
    pub async fn read_all_messages(
        &self,
        session_id: &str,
        conversation_id: &str,
    ) -> anyhow::Result<Vec<TranscriptMessage>> {
        let live_state = {
            let guard = self.pool.lock().await;
            guard.sessions.get(session_id).cloned()
        };
        if let Some(state) = live_state {
            let cid = conversation_id.to_owned();
            return tokio::task::spawn_blocking(move || {
                read_all_messages_with_last_model_indexed(&*state.session, &cid, Some(&state.gate))
                    .map(|(messages, _)| messages)
            })
            .await?;
        }
        let inspector = self.inspect_session(session_id).await?;
        let cid = conversation_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let res = read_all_messages_with_last_model_indexed(&inspector, &cid, None)
                .map(|(messages, _)| messages);
            inspector.close();
            res
        })
        .await?
    }

}
