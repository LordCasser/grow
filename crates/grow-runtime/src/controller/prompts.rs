//! Prompt submission, cancellation/withdrawal, draft-queue steering/draining, local bash, and background tasks.

use super::*;

impl RuntimeController {
    /// Submit a user prompt (multimodal `ContentPart`s) to the focused session.
    pub async fn submit_prompt(
        self: &Arc<Self>,
        parts: Vec<ContentPart>,
        force_steer: bool,
    ) -> anyhow::Result<()> {
        self.submit_prompt_for(None, parts, force_steer).await
    }

    /// Submit a user prompt (multimodal `ContentPart`s) to an explicit `session_id` (or the
    /// focused session when `session_id` is `None`).
    /// - If `force_steer` is true while a turn is active, injects immediately via `Directive("steer")`.
    /// - If a turn is active and `force_steer` is false, queues in `DraftQueue` (editable/holdable).
    /// - Otherwise starts a new turn via `Session::submit_parts`.
    pub async fn submit_prompt_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        parts: Vec<ContentPart>,
        force_steer: bool,
    ) -> anyhow::Result<()> {
        self.submit_prompt_with_skills_for(session_id, parts, Vec::new(), force_steer, None)
            .await
    }

    /// Submit a user prompt with optional explicit `/skill` selections (`grow/skillSelection`)
    /// expanded host-side into a trailing `<skill_information>` part for model context while
    /// keeping user-visible transcript, hooks, `last_prompt`, and `QueuePane` drafts clean.
    /// Keep the sending client's prompt identity on the root directive for cancellation.
    pub async fn submit_prompt_with_skills_for(
        self: &Arc<Self>,
        session_id: Option<&str>,
        parts: Vec<ContentPart>,
        explicit_skills: Vec<ExplicitSkillSelection>,
        force_steer: bool,
        prompt_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let _submission = state.prompt_submission.lock().await;
        let plain_text: String = parts
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");

        if let HookDecision::Deny { reason, .. } = state
            .hooks
            .check_user_prompt(&state.session_id, &plain_text)
            .await
        {
            anyhow::bail!("Prompt blocked by UserPromptSubmit hook: {reason}");
        }

        // Bump recap epoch immediately so any in-flight recap from an earlier
        // idle window is cancelled instead of landing beneath this newer prompt.
        state.recap_gate.bump_epoch();

        let display_text = format_prompt_display_text(&parts);

        // Update non-title session metadata (`last_prompt`, `updated_at_ms`) inside Solaris
        // engine; image-only prompts still record their display summary so the session stays
        // discoverable in `/resume` and Dashboard without consuming the LLM title slot.
        let meta_snapshot = {
            let mut meta = state.meta.write();
            meta.updated_at_ms = chrono::Utc::now().timestamp_millis();
            if !plain_text.trim().is_empty() {
                meta.last_prompt = Some(plain_text.chars().take(240).collect());
            } else if let Some(ref disp) = display_text
                && !disp.trim().is_empty()
            {
                meta.last_prompt = Some(disp.chars().take(240).collect());
            }
            meta.clone()
        };
        persist_session_metadata(&state.session, &meta_snapshot).await;

        let title_model = self.config.read().session_title_model.clone();
        seed_and_spawn_session_title(
            &state.session_id,
            &state.session,
            &state.meta,
            &state.title_generation_claimed,
            &state.title_persist_mutex,
            &self.event_tx.scoped(&state.session_id),
            title_model,
            &plain_text,
        )
        .await;

        let skill_info = expand_explicit_skill_selections(&state, &explicit_skills).await;
        let mut wire_parts = parts.clone();
        if let Some(ref info) = skill_info {
            wire_parts.push(ContentPart::text(info.clone()));
        }

        let is_active = is_root_conversation_active(&state.session);
        if is_active {
            if force_steer {
                let parts_json: Vec<Value> = wire_parts.iter().map(ContentPart::to_json).collect();
                let mut opts = DirectiveOptions::new();
                opts.conversation_id = Some("main".to_owned());
                opts.cancel_running_tools = false;
                opts.cascade_children = false;
                match state
                    .session
                    .directive(
                        "interrupt",
                        vec![json!({"type": "message", "content": parts_json})],
                        opts,
                    )
                    .await
                {
                    Ok(_) => {
                        if let Some(text) = display_text {
                            let _ = self.event_tx.send_for(
                                &state.session_id,
                                RuntimeEvent::UserPromptAccepted {
                                    conversation_id: "main".to_owned(),
                                    message_id: None,
                                    text,
                                    is_interjection: true,
                                },
                            );
                        }
                        return Ok(());
                    }
                    Err(e) => {
                        // Guard against active->idle TOCTOU: if the turn settled right before
                        // `interrupt` landed, fall through and submit directly as the next turn.
                        if is_root_conversation_active(&state.session) {
                            return Err(anyhow::anyhow!("interrupt failed: {e}"));
                        }
                    }
                }
            } else {
                let attachments = content_parts_to_draft_attachments(&parts);
                let items = {
                    let mut q = state.draft_queue.write();
                    q.enqueue_with_id_and_skill_info(prompt_id, plain_text, attachments, skill_info);
                    q.snapshot().items
                };
                let _ = self
                    .event_tx
                    .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
                // Guard against active->idle TOCTOU: if the turn settled while enqueueing,
                // immediately drain the ready draft so it never strands in `QueuePane`.
                if !is_root_conversation_active(&state.session) {
                    let _ = drain_next_ready_draft_if_idle(&state, &self.event_tx).await;
                }
                return Ok(());
            }
        }

        flush_pending_controls_if_idle(&state, &self.event_tx).await?;
        maybe_bootstrap_goal_from_user_prompt(&state, &self.event_tx, &parts).await;

        let request_id = compose_prompt_request_id(&state.session, prompt_id)?;
        let resolved_prompt_id = parse_prompt_request_id(&request_id)
            .map(|(_, _, id)| id.to_owned())
            .or_else(|| prompt_id.map(str::to_owned));
        state
            .session
            .submit_parts(wire_parts, Some("main"), Some(&request_id))
            .await
            .map_err(|e| anyhow::anyhow!("submit failed ({}): {e}", e.code))?;
        if let Some(text) = display_text {
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::UserPromptAccepted {
                    conversation_id: "main".to_owned(),
                    message_id: resolved_prompt_id,
                    text,
                    is_interjection: false,
                },
            );
        }
        // Broadcast authoritative `DraftQueue` snapshot after direct submission so any client
        // optimistic echo pushed before a turn-end/paused TOCTOU race reconciles immediately.
        let queue_items = state.draft_queue.read().snapshot().items;
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(queue_items));
        Ok(())
    }

    pub async fn cancel_turn(&self, cascade_children: bool) -> anyhow::Result<()> {
        self.cancel_turn_for(None, cascade_children).await
    }

    pub async fn cancel_turn_for(
        &self,
        session_id: Option<&str>,
        cascade_children: bool,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some("main".to_owned());
        opts.cancel_running_tools = true;
        opts.cascade_children = cascade_children;
        state
            .session
            .directive("cancel", Vec::new(), opts)
            .await
            .map_err(|e| anyhow::anyhow!("cancel failed: {e}"))?;
        let _ = flush_pending_controls_if_idle(&state, &self.event_tx).await;
        Ok(())
    }

    /// Cancel only the submitted root turn. A concurrent settlement, later prompt,
    /// or changed branch must never make us roll back some other turn.
    pub async fn withdraw_prompt_for(
        self: &Arc<Self>,
        session_id: &str,
        prompt_id: &str,
        cascade_children: bool,
    ) -> anyhow::Result<String> {
        let state = self.session_state(Some(session_id)).await?;
        let _submission = state.prompt_submission.lock().await;
        let session = &state.session;
        let turn = session
            .turns(Some("main"))?
            .pop()
            .ok_or_else(|| anyhow::anyhow!("No submitted turn to withdraw"))?;
        let request = turn["requestId"].as_str().unwrap_or_default();
        anyhow::ensure!(
            parse_prompt_request_id(request).is_some_and(|(_, _, id)| id == prompt_id)
                && turn["status"] == "running",
            "This prompt is no longer the active turn"
        );
        let turn_id = turn["turnId"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing turn ID"))?;
        let point = rewind_point_before_request(session, request)?;
        self.cancel_turn_for(Some(session_id), cascade_children)
            .await?;
        let head = session
            .branches()?
            .into_iter()
            .find(|b| b.is_current)
            .ok_or_else(|| anyhow::anyhow!("Missing active conversation branch"))?;
        anyhow::ensure!(
            session
                .turns(Some("main"))?
                .last()
                .is_some_and(|last| { last["turnId"] == turn_id && last["status"] == "cancelled" }),
            "The conversation advanced during cancellation"
        );
        self.rewind_session_for_at_head(
            Some(session_id),
            &point,
            Some((&head.branch_id, &head.head)),
            false,
        )
        .await?;
        Ok(turn_id.to_owned())
    }

    pub async fn queue_hold_for_edit(
        &self,
        id: &str,
        edit_id: String,
    ) -> anyhow::Result<Result<u64, &'static str>> {
        self.queue_hold_for_edit_for(None, id, None, edit_id).await
    }

    pub async fn queue_hold_for_edit_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        expected_version: Option<u64>,
        edit_id: String,
    ) -> anyhow::Result<Result<u64, &'static str>> {
        let state = self.session_state(session_id).await?;
        let (res, items) = {
            let mut q = state.draft_queue.write();
            let res = q.hold_for_edit(id, expected_version, edit_id);
            (res, q.snapshot().items)
        };
        if res.is_ok() {
            let _ = self
                .event_tx
                .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        }
        Ok(res)
    }

    /// Immediately propagate `[ui].combine_queued_prompts` into runtime config and all open
    /// session tool gates (called when toggled in interactive `/settings`).
    pub async fn set_combine_queued_prompts(&self, enabled: bool) {
        self.config.write().combine_queued_prompts = enabled;
        let open_sessions: Vec<Arc<ActiveSessionState>> = {
            let pool = self.pool.lock().await;
            pool.sessions.values().cloned().collect()
        };
        for state in open_sessions {
            state.gate.set_combine_queued_prompts(enabled);
        }
    }

    pub async fn queue_release_edit(&self, id: &str, edit_id: &str) -> anyhow::Result<bool> {
        self.queue_release_edit_for(None, id, edit_id).await
    }

    pub async fn queue_release_edit_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        edit_id: &str,
    ) -> anyhow::Result<bool> {
        let state = self.session_state(session_id).await?;
        let (ok, items) = {
            let mut q = state.draft_queue.write();
            let ok = q.release_edit(id, edit_id);
            (ok, q.snapshot().items)
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        if ok && !is_root_conversation_active(&state.session) {
            let _ = drain_next_ready_draft_if_idle(&state, &self.event_tx).await;
        }
        Ok(ok)
    }

    pub async fn queue_edit_text(
        &self,
        id: &str,
        expected_version: Option<u64>,
        new_text: String,
    ) -> anyhow::Result<()> {
        self.queue_edit_text_for(None, id, expected_version, new_text)
            .await
    }

    pub async fn queue_edit_text_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        expected_version: Option<u64>,
        new_text: String,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let items = {
            let mut q = state.draft_queue.write();
            q.edit_text(id, expected_version, new_text)
                .map_err(|e| anyhow::anyhow!(e))?;
            q.snapshot().items
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        if !is_root_conversation_active(&state.session) {
            let _ = drain_next_ready_draft_if_idle(&state, &self.event_tx).await;
        }
        Ok(())
    }

    pub async fn queue_remove(
        &self,
        id: &str,
        expected_version: Option<u64>,
    ) -> anyhow::Result<()> {
        self.queue_remove_for(None, id, expected_version).await
    }

    pub async fn queue_remove_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        expected_version: Option<u64>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let items = {
            let mut q = state.draft_queue.write();
            q.remove(id, expected_version)
                .map_err(|e| anyhow::anyhow!(e))?;
            q.snapshot().items
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        Ok(())
    }

    pub async fn queue_reorder(&self, ordered_ids: &[String]) -> anyhow::Result<()> {
        self.queue_reorder_for(None, ordered_ids).await
    }

    pub async fn queue_reorder_for(
        &self,
        session_id: Option<&str>,
        ordered_ids: &[String],
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let items = {
            let mut q = state.draft_queue.write();
            q.reorder(ordered_ids).map_err(|e| anyhow::anyhow!(e))?;
            q.snapshot().items
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        Ok(())
    }

    pub async fn queue_clear(&self) -> anyhow::Result<()> {
        self.queue_clear_for(None).await
    }

    pub async fn queue_clear_for(&self, session_id: Option<&str>) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let items = {
            let mut q = state.draft_queue.write();
            q.clear();
            q.snapshot().items
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        Ok(())
    }

    pub async fn queue_interject(&self, id: &str, new_text: Option<String>) -> anyhow::Result<()> {
        self.queue_interject_for(None, id, new_text).await
    }

    pub async fn queue_interject_for(
        &self,
        session_id: Option<&str>,
        id: &str,
        new_text: Option<String>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let (popped, items) = {
            let mut q = state.draft_queue.write();
            let item = q.take_for_steer(id, new_text);
            (item, q.snapshot().items)
        };
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::QueueUpdated(items));
        if let Some(draft) = popped {
            let parts = draft_item_to_content_parts(&draft);
            let display_text = format_prompt_display_text(&parts);
            let msg_id = draft.id.clone();
            let dispatch_res: anyhow::Result<bool> = if is_root_conversation_active(&state.session) {
                let parts_json: Vec<Value> = parts.iter().map(ContentPart::to_json).collect();
                let mut opts = DirectiveOptions::new();
                opts.conversation_id = Some("main".to_owned());
                opts.cancel_running_tools = false;
                opts.cascade_children = false;
                match state
                    .session
                    .directive(
                        "interrupt",
                        vec![json!({"type": "message", "content": parts_json})],
                        opts,
                    )
                    .await
                {
                    Ok(_) => Ok(true),
                    Err(_e) if !is_root_conversation_active(&state.session) => {
                        let _ = flush_pending_controls_if_idle(&state, &self.event_tx).await;
                        maybe_bootstrap_goal_from_user_prompt(&state, &self.event_tx, &parts).await;
                        submit_queued_prompt(&state.session, parts, Some(&draft.id))
                            .await
                            .map(|_| false)
                    }
                    Err(e) => Err(anyhow::anyhow!("queue interrupt failed: {e}")),
                }
            } else {
                let _ = flush_pending_controls_if_idle(&state, &self.event_tx).await;
                maybe_bootstrap_goal_from_user_prompt(&state, &self.event_tx, &parts).await;
                submit_queued_prompt(&state.session, parts, Some(&draft.id))
                    .await
                    .map(|_| false)
            };
            match dispatch_res {
                Ok(was_interjection) => {
                    if let Some(text) = display_text {
                        let _ = self.event_tx.send_for(
                            &state.session_id,
                            RuntimeEvent::UserPromptAccepted {
                                conversation_id: "main".to_owned(),
                                message_id: Some(msg_id),
                                text,
                                is_interjection: was_interjection,
                            },
                        );
                    }
                }
                Err(err) => {
                    let restored = {
                        let mut q = state.draft_queue.write();
                        q.push_front(draft);
                        q.snapshot().items
                    };
                    let _ = self
                        .event_tx
                        .send_for(&state.session_id, RuntimeEvent::QueueUpdated(restored));
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    /// Directly steer an active or idle child conversation by explicit `conversation_id`
    /// without mutating session `foreground` focus in `journal.jsonl`.
    pub async fn steer_conversation_for(
        &self,
        session_id: Option<&str>,
        conversation_id: &str,
        text: &str,
    ) -> anyhow::Result<()> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            anyhow::bail!("steer message cannot be empty");
        }
        let state = self.session_state(session_id).await?;
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some(conversation_id.to_owned());
        opts.cancel_running_tools = false;
        opts.cascade_children = false;
        state
            .session
            .directive(
                "interrupt",
                vec![json!({"type": "message", "content": trimmed})],
                opts,
            )
            .await
            .map_err(|e| anyhow::anyhow!("interrupt conversation '{conversation_id}' failed: {e}"))?;
        let _ = self.event_tx.send_for(
            &state.session_id,
            RuntimeEvent::UserPromptAccepted {
                conversation_id: conversation_id.to_owned(),
                message_id: None,
                text: trimmed.to_owned(),
                is_interjection: true,
            },
        );
        Ok(())
    }

    pub async fn kill_background_task(&self, task_id: &str) -> anyhow::Result<()> {
        self.kill_background_task_for(None, task_id).await
    }

    pub async fn kill_background_task_for(
        &self,
        session_id: Option<&str>,
        task_id: &str,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let _ = state.terminal_backend.kill_task(task_id).await;
        let snapshot = {
            let mut map = state.gate.background_tasks.write();
            if let Some(entry) = map.get_mut(task_id) {
                entry.running = false;
                if entry.exit_code.is_none() && entry.signal.is_none() {
                    entry.signal = Some("killed".to_owned());
                }
            }
            map.values().cloned().collect::<Vec<_>>()
        };
        let _ = self.event_tx.send_for(
            &state.session_id,
            RuntimeEvent::BackgroundTasksUpdated(snapshot),
        );
        Ok(())
    }

    pub async fn cancel_subagent(&self, conversation_id: &str) -> anyhow::Result<()> {
        self.cancel_subagent_for(None, conversation_id).await
    }

    pub async fn cancel_subagent_for(
        &self,
        session_id: Option<&str>,
        conversation_id: &str,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some(conversation_id.to_owned());
        opts.cancel_running_tools = true;
        opts.cascade_children = true;
        state
            .session
            .directive("cancel", Vec::new(), opts)
            .await
            .map_err(|e| anyhow::anyhow!("cancel subagent failed: {e}"))?;
        Ok(())
    }

    /// Delete a scheduled `/loop` task via the active session's `SchedulerActor`.
    pub async fn delete_scheduled_task(&self, task_id: &str) -> anyhow::Result<bool> {
        self.delete_scheduled_task_for(None, task_id).await
    }

    pub async fn delete_scheduled_task_for(
        &self,
        session_id: Option<&str>,
        task_id: &str,
    ) -> anyhow::Result<bool> {
        let state = self.session_state(session_id).await?;
        let Some(ref handle) = state.scheduler_handle else {
            anyhow::bail!("scheduler actor is not available in this session");
        };
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        handle
            .0
            .send(SchedulerCommand::Delete {
                id: task_id.to_owned(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("scheduler actor channel closed"))?;
        let deleted = reply_rx
            .await
            .map_err(|_| anyhow::anyhow!("scheduler actor dropped delete reply"))?
            .map_err(|e| anyhow::anyhow!("scheduler delete failed: {e}"))?;
        if deleted {
            let list = {
                let mut map = state.gate.scheduled_tasks.write();
                map.remove(task_id);
                map.values().cloned().collect::<Vec<_>>()
            };
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::ScheduledTasksUpdated(list),
            );
        }
        Ok(deleted)
    }

    /// Execute a local `! <cmd>` shell command directly in the session's `TerminalBackend`
    /// (respecting the active working directory and OS sandbox) without calling the LLM.
    pub async fn run_local_shell_command(&self, command: &str) -> anyhow::Result<TerminalRunResult> {
        self.run_local_shell_command_for(None, command).await
    }

    pub async fn run_local_shell_command_for(
        &self,
        session_id: Option<&str>,
        command: &str,
    ) -> anyhow::Result<TerminalRunResult> {
        let (terminal, cwd, session_files_dir, owner_session_id) =
            if let Some(state) = self.resolve_optional_session(session_id).await {
                (
                    Arc::clone(&state.terminal_backend),
                    state.cwd.clone(),
                    state.session_files_dir.clone(),
                    Some(state.session_id.clone()),
                )
            } else {
                let cwd = self.base_cwd.read().clone();
                let terminal: Arc<dyn tools::computer::types::TerminalBackend> =
                    Arc::new(tools::computer::local::terminal::LocalTerminalBackend::new());
                (terminal, cwd, std::env::temp_dir(), None)
            };
        let _ = std::fs::create_dir_all(&session_files_dir);
        let out_file = session_files_dir.join(format!(
            "local-bash-{}.log",
            uuid::Uuid::now_v7()
        ));
        let req = TerminalRunRequest {
            command: command.to_owned(),
            working_directory: cwd,
            env: std::collections::HashMap::new(),
            timeout: Duration::from_secs(120),
            output_byte_limit: 64 * 1024,
            output_file: out_file,
            notification_handle: tools::notification::ToolNotificationHandle::noop(),
            tool_call_id: format!("local-bash-{}", uuid::Uuid::now_v7()),
            display_command: Some(command.to_owned()),
            auto_background_on_timeout: false,
            foreground_block_budget: None,
            kind: TaskKind::Bash,
            owner_session_id,
            goal_id: None,
            goal_definition_revision: None,
            description: Some(format!("! {command}")),
        };
        terminal
            .run(req)
            .await
            .map_err(|e| anyhow::anyhow!("local shell command failed: {e}"))
    }

    /// Execute a local `! <cmd>` shell command AND project its execution directly into the
    /// live event stream (`TurnStarted` -> `ToolCallState(Running|Completed)` -> `TurnCompleted`)
    /// without sending the command to the LLM.
    pub async fn execute_local_bash_turn(
        &self,
        command: &str,
    ) -> anyhow::Result<TerminalRunResult> {
        self.execute_local_bash_turn_for(None, command, None).await
    }

    pub async fn execute_local_bash_turn_for(
        &self,
        session_id: Option<&str>,
        command: &str,
        prompt_id: Option<&str>,
    ) -> anyhow::Result<TerminalRunResult> {
        let sender = match self.resolve_optional_session(session_id).await {
            Some(state) => self.event_tx.scoped(&state.session_id),
            None => self.event_tx.clone(),
        };
        let turn_id = format!("local-bash-{}", uuid::Uuid::now_v7());
        let call_id = format!("call-{}", uuid::Uuid::now_v7());
        let pid_owned = prompt_id.map(str::to_owned);
        let _ = sender.send(RuntimeEvent::TurnStarted {
            conversation_id: "main".to_owned(),
            turn_id: turn_id.clone(),
            prompt_id: pid_owned.clone(),
        });
        let _ = sender.send(RuntimeEvent::ToolCallState {
            conversation_id: "main".to_owned(),
            turn_id: turn_id.clone(),
            call_id: call_id.clone(),
            call_ref: call_id.clone(),
            tool_name: "bash".to_owned(),
            status: ToolCallLifecycle::Running,
            raw_input: Some(json!({ "command": command })),
            raw_output: None,
            output_text: None,
            schedule: None,
            is_error: false,
            diff_preview: None,
        });
        let run_res = self.run_local_shell_command_for(session_id, command).await;
        match run_res {
            Ok(out) => {
                let is_err = out.exit_code.is_some_and(|c| c != 0) || out.timed_out;
                let text = if out.combined_output.trim().is_empty() {
                    format!("(exit code: {})", out.exit_code.unwrap_or(0))
                } else {
                    out.combined_output.clone()
                };
                let _ = sender.send(RuntimeEvent::ToolCallState {
                    conversation_id: "main".to_owned(),
                    turn_id: turn_id.clone(),
                    call_id: call_id.clone(),
                    call_ref: call_id,
                    tool_name: "bash".to_owned(),
                    status: if is_err {
                        ToolCallLifecycle::Failed
                    } else {
                        ToolCallLifecycle::Completed
                    },
                    raw_input: Some(json!({ "command": command })),
                    raw_output: None,
                    output_text: Some(text),
                    schedule: None,
                    is_error: is_err,
                    diff_preview: None,
                });
                let _ = sender.send(RuntimeEvent::TurnCompleted {
                    conversation_id: "main".to_owned(),
                    turn_id,
                    prompt_id: pid_owned,
                    usage: PromptUsage::default(),
                    structured_output: None,
                });
                Ok(out)
            }
            Err(err) => {
                let _ = sender.send(RuntimeEvent::ToolCallState {
                    conversation_id: "main".to_owned(),
                    turn_id: turn_id.clone(),
                    call_id: call_id.clone(),
                    call_ref: call_id,
                    tool_name: "bash".to_owned(),
                    status: ToolCallLifecycle::Failed,
                    raw_input: Some(json!({ "command": command })),
                    raw_output: None,
                    output_text: Some(err.to_string()),
                    schedule: None,
                    is_error: true,
                    diff_preview: None,
                });
                let _ = sender.send(RuntimeEvent::TurnCompleted {
                    conversation_id: "main".to_owned(),
                    turn_id,
                    prompt_id: pid_owned,
                    usage: PromptUsage::default(),
                    structured_output: None,
                });
                Err(err)
            }
        }
    }

}

/// Return `true` when `"main"` still has another in-flight foreground tool call in `turn_id`
/// (excluding `exclude_call_ref`, which is the call finishing right now) or any pending HITL
/// interaction (`ask_user` / approval) in the same batch.
///
/// Prevents a fast tool in a concurrent batch from prematurely draining `DraftQueue` into Solaris
/// `"steer"` while sibling foreground tools or interactions are still running.
pub(super) fn has_other_active_foreground_work(
    session: &Session,
    turn_id: &str,
    exclude_call_ref: Option<&str>,
) -> bool {
    let other_tool_active = !turn_id.is_empty()
        && session
            .tool_facts(Some("main"), Some(turn_id), None, 0)
            .ok()
            .is_some_and(|facts| {
                facts.iter().any(|f| {
                    let cr = f["callRef"].as_str().unwrap_or("");
                    if exclude_call_ref.is_some_and(|ex| !ex.is_empty() && ex == cr) {
                        return false;
                    }
                    matches!(
                        f["status"].as_str(),
                        Some("queued" | "awaiting_approval" | "running")
                    )
                })
            });
    if other_tool_active {
        return true;
    }
    session
        .interactions()
        .list_pending(Some("main"))
        .ok()
        .is_some_and(|list| !list.is_empty())
}

/// Pop and inject the next ready draft (or combined plain batch when `combine_queued_prompts` is
/// enabled) into an active `main` turn via Solaris `"steer"` at a completed tool-step batch
/// boundary (only once no other foreground tool calls or pending interactions remain active).
/// Returns `true` iff a draft batch was popped and accepted by Solaris.
pub(crate) async fn drain_next_ready_draft_as_steer(
    session: &Arc<Session>,
    draft_queue: &Arc<RwLock<DraftQueue>>,
    event_tx: &RuntimeEventSender,
    combine_queued_prompts: bool,
    turn_id: &str,
    exclude_call_ref: Option<&str>,
) -> bool {
    if !is_root_conversation_active(session) {
        return false;
    }
    if has_other_active_foreground_work(session, turn_id, exclude_call_ref) {
        return false;
    }
    let (batch, remaining) = {
        let mut q = draft_queue.write();
        let batch = q.pop_next_batch_for_idle(combine_queued_prompts);
        (batch, q.snapshot().items)
    };
    if batch.is_empty() {
        return false;
    }
    let _ = event_tx.send(RuntimeEvent::QueueUpdated(remaining));
    let parts = draft_batch_to_content_parts(&batch);
    let accepted_items: Vec<(String, String)> = batch
        .iter()
        .filter_map(|item| {
            let item_parts = draft_item_to_content_parts(item);
            let text = format_prompt_display_text(&item_parts)?;
            Some((item.id.clone(), text))
        })
        .collect();
    let parts_json: Vec<Value> = parts.iter().map(ContentPart::to_json).collect();
    let mut opts = DirectiveOptions::new();
    opts.conversation_id = Some("main".to_owned());
    match session
        .directive(
            "steer",
            vec![json!({"type": "message", "content": parts_json})],
            opts,
        )
        .await
    {
        Ok(_) => {
            for (msg_id, text) in accepted_items {
                let _ = event_tx.send(RuntimeEvent::UserPromptAccepted {
                    conversation_id: "main".to_owned(),
                    message_id: Some(msg_id),
                    text,
                    is_interjection: true,
                });
            }
            true
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                "step-boundary draft steer failed; restoring items to front of queue"
            );
            let restored = {
                let mut q = draft_queue.write();
                q.push_front_batch(batch);
                q.snapshot().items
            };
            let _ = event_tx.send(RuntimeEvent::QueueUpdated(restored));
            false
        }
    }
}

/// Convenience wrapper for tool-execution tails (`wrap_native_tool` / `wrap_mcp_tool`) that only
/// hold a reference to [`LiveToolGateState`].
pub(crate) async fn drain_next_ready_draft_as_steer_from_gate(
    gate: &LiveToolGateState,
    turn_id: &str,
    call_ref: &str,
) -> bool {
    let Some(session) = gate.session_weak.read().upgrade() else {
        return false;
    };
    let Some(draft_queue) = gate.draft_queue_weak.read().upgrade() else {
        return false;
    };
    let Some(event_tx) = gate.session_event_tx.read().clone() else {
        return false;
    };
    drain_next_ready_draft_as_steer(
        &session,
        &draft_queue,
        &event_tx,
        gate.combine_queued_prompts_enabled(),
        turn_id,
        Some(call_ref),
    )
    .await
}

/// Shared idle-boundary draft drainer used by both explicit idle transitions and `WatchStream`
/// `"conversation_state"` (`lifecycle == "idle"`). Restores popped drafts on submission failure
/// and emits `UserPromptAccepted` for every admitted item.
pub(super) async fn drain_next_ready_draft_if_idle_inner(
    session: &Arc<Session>,
    state_opt: Option<&ActiveSessionState>,
    draft_queue: &Arc<RwLock<DraftQueue>>,
    combine_queued_prompts: bool,
    event_tx: &RuntimeEventSender,
) -> anyhow::Result<bool> {
    if is_root_conversation_active(session) {
        return Ok(false);
    }
    if let Some(state) = state_opt {
        flush_pending_controls_if_idle(state, event_tx).await?;
    }
    let (batch, remaining) = {
        let mut q = draft_queue.write();
        let batch = q.pop_next_batch_for_idle(combine_queued_prompts);
        (batch, q.snapshot().items)
    };
    if batch.is_empty() {
        return Ok(false);
    }
    let _ = event_tx.send(RuntimeEvent::QueueUpdated(remaining));
    let parts = draft_batch_to_content_parts(&batch);
    let lead_id = batch[0].id.clone();
    let accepted_items: Vec<(String, String)> = batch
        .iter()
        .filter_map(|item| {
            let item_parts = draft_item_to_content_parts(item);
            let text = format_prompt_display_text(&item_parts)?;
            Some((item.id.clone(), text))
        })
        .collect();
    if let Some(state) = state_opt {
        maybe_bootstrap_goal_from_user_prompt(state, event_tx, &parts).await;
    }
    if let Err(err) = submit_queued_prompt(session, parts, Some(&lead_id)).await {
        let restored = {
            let mut q = draft_queue.write();
            q.push_front_batch(batch);
            q.snapshot().items
        };
        let _ = event_tx.send(RuntimeEvent::QueueUpdated(restored));
        return Err(err);
    }
    for (msg_id, text) in accepted_items {
        let _ = event_tx.send(RuntimeEvent::UserPromptAccepted {
            conversation_id: "main".to_owned(),
            message_id: Some(msg_id),
            text,
            is_interjection: false,
        });
    }
    Ok(true)
}

/// Pop and submit the next non-held queued draft when `main` is idle, restoring the item to
/// the front of `DraftQueue` if submission fails so user drafts are never lost.
pub(super) async fn drain_next_ready_draft_if_idle(
    state: &ActiveSessionState,
    event_tx: &RuntimeEventSender,
) -> anyhow::Result<bool> {
    let scoped = event_tx.scoped(&state.session_id);
    drain_next_ready_draft_if_idle_inner(
        &state.session,
        Some(state),
        &state.draft_queue,
        state.gate.combine_queued_prompts_enabled(),
        &scoped,
    )
    .await
}

pub(super) fn content_parts_to_draft_attachments(parts: &[ContentPart]) -> Vec<DraftAttachment> {
    parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::Image { media_type, data } => Some(DraftAttachment {
                media_type: media_type.clone(),
                bytes: data.as_bytes().to_vec(),
            }),
            ContentPart::Text { .. } => None,
        })
        .collect()
}

/// Explicit user `/skill` invocation metadata (`grow/skillSelection`) resolved host-side.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExplicitSkillSelection {
    pub name: String,
    pub path: String,
    pub plugin_name: Option<String>,
    pub raw_text: String,
}

pub(super) fn extract_slash_skill_args(raw_text: &str) -> &str {
    let trimmed = raw_text.trim();
    if let Some(rest) = trimmed.strip_prefix('/') {
        rest.split_once(char::is_whitespace)
            .map(|(_, args)| args.trim())
            .unwrap_or("")
    } else {
        ""
    }
}

pub(super) fn is_synthetic_skill_information_block(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.starts_with("<skill_information>\n") && trimmed.ends_with("</skill_information>")
}

pub(super) async fn expand_explicit_skill_selections(
    state: &ActiveSessionState,
    selections: &[ExplicitSkillSelection],
) -> Option<String> {
    if selections.is_empty() {
        return None;
    }
    let mut catalog = state.available_skills.read().clone();
    let overlay = state.overlay.read().clone();
    apply_skill_overlay(&mut catalog, &overlay);

    let mut blocks = Vec::new();
    let mut matched_skills: Vec<SkillInfo> = Vec::new();
    let cancel = CancellationToken::new();

    for sel in selections {
        // Only match enabled, user-invocable skills from the session's trusted skill catalog
        // (never open arbitrary paths from untrusted prompt metadata). Skills with
        // `disable_model_invocation: true` ARE explicitly allowed here when `user_invocable`.
        let matched = catalog
            .iter()
            .filter(|s| s.enabled && s.user_invocable)
            .find(|s| !sel.path.is_empty() && s.path == sel.path)
            .or_else(|| {
                catalog.iter().filter(|s| s.enabled && s.user_invocable).find(|s| {
                    (s.name == sel.name || format_skill_name(s) == sel.name)
                        && (sel.plugin_name.is_none() || s.plugin_name == sel.plugin_name)
                })
            });
        let Some(skill) = matched else {
            tracing::warn!(
                session_id = %state.session_id,
                skill_name = %sel.name,
                skill_path = %sel.path,
                "explicit /skill selection not found in enabled user-invocable catalog"
            );
            continue;
        };
        let args_str = extract_slash_skill_args(&sel.raw_text);
        let base_dir_buf = skill_base_dir(skill);
        let skill_dir_str = base_dir_buf
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned());
        let sub_ctx = SubstitutionContext {
            skill_dir: skill_dir_str.as_deref(),
            session_id: Some(state.session_id.as_str()),
            plugin_root: skill.plugin_root.as_deref(),
            plugin_data: skill.plugin_data.as_deref(),
        };
        match prepare_skill_content(
            skill,
            (!args_str.is_empty()).then_some(args_str),
            &sub_ctx,
            &cancel,
        )
        .await
        {
            Ok(body) => {
                let final_body = if let Some(ref dir) = skill_dir_str {
                    format!(
                        "Base directory for this skill: {dir}\nResolve any relative paths mentioned in this skill against this base directory (not the project working directory), and strip any `#anchor` fragment before calling file-reading tools.\n\n{body}"
                    )
                } else {
                    body
                };
                let display_name = format_skill_name(skill);
                blocks.push(build_skill_block(&display_name, args_str, &final_body));
                matched_skills.push(skill.clone());
            }
            Err(err) => {
                tracing::warn!(
                    session_id = %state.session_id,
                    skill = %skill.name,
                    error = %err,
                    "failed to expand explicit /skill selection"
                );
            }
        }
    }

    if blocks.is_empty() {
        return None;
    }
    let refs: Vec<SkillRef<'_>> = matched_skills
        .iter()
        .map(|s| SkillRef {
            name: s.name.as_str(),
            path: s.path.as_str(),
        })
        .collect();
    let info = build_skill_information(&blocks, &refs);
    (!info.trim().is_empty()).then_some(info)
}

pub(super) fn draft_batch_to_content_parts(batch: &[DraftQueueItem]) -> Vec<ContentPart> {
    if batch.len() == 1 {
        return draft_item_to_content_parts(&batch[0]);
    }
    let joined = batch
        .iter()
        .map(|item| item.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    vec![ContentPart::text(joined)]
}

pub(super) fn draft_item_to_content_parts(item: &DraftQueueItem) -> Vec<ContentPart> {
    let mut parts = Vec::with_capacity(2 + item.attachments.len());
    if !item.text.is_empty() || item.attachments.is_empty() {
        parts.push(ContentPart::text(item.text.clone()));
    }
    for att in &item.attachments {
        let data = String::from_utf8_lossy(&att.bytes).into_owned();
        if !data.is_empty() {
            parts.push(ContentPart::image(att.media_type.clone(), data));
        }
    }
    if let Some(ref info) = item.skill_information
        && !info.trim().is_empty()
    {
        parts.push(ContentPart::text(info.clone()));
    }
    parts
}

pub(super) async fn submit_queued_prompt(
    session: &Arc<Session>,
    parts: Vec<ContentPart>,
    prompt_id: Option<&str>,
) -> anyhow::Result<()> {
    let request_id = compose_prompt_request_id(session, prompt_id)?;
    session
        .submit_parts(parts, Some("main"), Some(&request_id))
        .await
        .map_err(|err| anyhow::anyhow!("queued draft submit failed ({}): {err}", err.code))?;
    Ok(())
}

/// The current branch head is available without loading the full timeline. Keep
/// it in the SDK's public request identifier so a later picker can distinguish
/// turn boundaries from extra control-only safe points.
pub(crate) fn compose_prompt_request_id(
    session: &Session,
    prompt_id: Option<&str>,
) -> anyhow::Result<String> {
    let branch = session
        .branches()?
        .into_iter()
        .find(|b| b.is_current)
        .ok_or_else(|| anyhow::anyhow!("Missing active conversation branch"))?;
    let prompt = prompt_id
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let node = if branch.head_seq == branch.created_seq {
        &branch.base_head
    } else {
        &branch.head
    };
    Ok(format!("grow.{node}.{}.{prompt}", branch.head_seq))
}

pub(crate) fn parse_prompt_request_id(id: &str) -> Option<(&str, u64, &str)> {
    let (node, rest) = id.strip_prefix("grow.")?.split_once('.')?;
    let (seq, prompt) = rest.split_once('.')?;
    Some((node, seq.parse().ok()?, prompt))
}

pub(super) fn format_prompt_display_text(parts: &[ContentPart]) -> Option<String> {
    let mut texts = Vec::new();
    let mut images_count = 0usize;
    for part in parts {
        match part {
            ContentPart::Text { text } => {
                if !text.trim().is_empty() && !is_synthetic_skill_information_block(text) {
                    texts.push(text.as_str());
                }
            }
            ContentPart::Image { .. } => images_count += 1,
        }
    }
    if !texts.is_empty() {
        Some(texts.join("\n"))
    } else if images_count > 0 {
        Some(format!("[{images_count} attached image(s)]"))
    } else {
        None
    }
}

