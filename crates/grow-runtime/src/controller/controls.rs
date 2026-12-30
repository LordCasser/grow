//! Serialized model/agent/behavior controls, permission mode, HITL interactions, Plan review, and Goal management.

use super::*;

impl RuntimeController {
    pub async fn switch_model(
        &self,
        model_key: &str,
        effort: Option<ReasoningEffort>,
    ) -> anyhow::Result<()> {
        self.switch_model_for(None, model_key, effort).await
    }

    pub async fn switch_model_for(
        &self,
        session_id: Option<&str>,
        model_key: &str,
        effort: Option<ReasoningEffort>,
    ) -> anyhow::Result<()> {
        let _ = self
            .switch_model_with_watermark(session_id, model_key, effort, None)
            .await?;
        Ok(())
    }

    pub async fn switch_model_with_watermark(
        &self,
        session_id: Option<&str>,
        model_key: &str,
        effort: Option<ReasoningEffort>,
        watermark: Option<ControlWatermark>,
    ) -> anyhow::Result<ControlApplyOutcome> {
        let state = self.session_state(session_id).await?;
        let _guard = state.control_mutex.lock().await;
        if !state
            .control_watermarks
            .lock()
            .accept(ControlDomain::Sampling, watermark)
        {
            return Ok(ControlApplyOutcome::Superseded);
        }

        // Write staged target BEFORE inspecting active state to close the idle-transition race.
        let prev_model_slot = {
            let mut pending = state.pending_controls.lock();
            let prev = (pending.model.clone(), pending.preserve_explicit_effort);
            pending.model = Some((model_key.to_owned(), effort));
            pending.preserve_explicit_effort = true;
            prev
        };

        if !is_root_conversation_active(&state.session) {
            let staged = std::mem::take(&mut *state.pending_controls.lock());
            commit_control_updates_locked(&state, &self.event_tx, staged, None, false).await?;
            return Ok(ControlApplyOutcome::AppliedOrStaged);
        }

        // Active root turn: dispatch a binding-only Solaris `steer` directive so the new
        // model/effort takes effect at the very next ReAct step boundary (`BoundaryCommit`)
        // instead of waiting for the entire turn to reach `idle` (or absorbs cleanly at
        // `idle` with zero phantom turns if no further step runs). `pending_controls.model`
        // stays staged until `conversation_binding` confirms commit so `Esc` cancellation
        // still preserves the requested switch.
        let live_before = read_main_committed_binding(&state.session);
        let had_staged_model = prev_model_slot.0.is_some();
        let matches_live_before = live_before
            .as_ref()
            .is_some_and(|(m, e)| m == model_key && *e == effort);

        if matches_live_before && !had_staged_model {
            let mut pending = state.pending_controls.lock();
            if pending
                .model
                .as_ref()
                .is_some_and(|(m, e)| m == model_key && *e == effort)
            {
                pending.model = None;
            }
            drop(pending);
            *state.current_model.write() = model_key.to_owned();
            *state.current_effort.write() = effort;
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::ModelChanged {
                    session_id: state.session_id.clone(),
                    model_id: model_key.to_owned(),
                    effort,
                },
            );
            return Ok(ControlApplyOutcome::AppliedOrStaged);
        }

        let effort_val = effort.map(|e| json!(e.as_str())).unwrap_or(Value::Null);
        let actions = vec![
            json!({"type": "model", "model": model_key}),
            json!({"type": "effort", "effort": effort_val}),
        ];
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some("main".to_owned());
        if let Err(err) = state.session.directive("steer", actions, opts).await {
            let mut pending = state.pending_controls.lock();
            pending.model = prev_model_slot.0;
            pending.preserve_explicit_effort = prev_model_slot.1;
            return Err(anyhow::anyhow!("session control directive failed: {err}"));
        }

        // Handle two immediate-convergence cases where Solaris won't emit a future
        // `conversation_binding` delta:
        // 1. Mid-turn reversal (`A -> B -> A` before `BoundaryCommit`): our `steer(A)`
        //    overrides the earlier queued `steer(B)` while live binding stayed `A`.
        // 2. Active-to-idle / boundary race: Solaris applied our binding synchronously
        //    before `directive("steer", ...)` returned.
        let live_after = read_main_committed_binding(&state.session);
        if live_after
            .as_ref()
            .is_some_and(|(m, e)| m == model_key && *e == effort)
        {
            {
                let mut pending = state.pending_controls.lock();
                if pending
                    .model
                    .as_ref()
                    .is_some_and(|(m, e)| m == model_key && *e == effort)
                {
                    pending.model = None;
                }
            }
            let changed = {
                let cur_model = state.current_model.read();
                let cur_effort = state.current_effort.read();
                *cur_model != model_key || *cur_effort != effort
            };
            if changed {
                *state.current_model.write() = model_key.to_owned();
                *state.current_effort.write() = effort;
                let meta_snapshot = {
                    let mut meta = state.meta.write();
                    meta.model = Some(model_key.to_owned());
                    meta.reasoning_effort = effort;
                    meta.clone()
                };
                persist_session_metadata(&state.session, &meta_snapshot).await;
            }
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::ModelChanged {
                    session_id: state.session_id.clone(),
                    model_id: model_key.to_owned(),
                    effort,
                },
            );
            if changed {
                let ctx = read_context_info(&state.session);
                state
                    .gate
                    .last_published_context_tokens
                    .store(ctx.used, Ordering::Release);
                let _ = self
                    .event_tx
                    .send_for(&state.session_id, RuntimeEvent::ContextUpdated(ctx));
            }
        }
        Ok(ControlApplyOutcome::AppliedOrStaged)
    }

    /// Switch the active primary coding Agent (`--agent` / `/agent <name|path>`), re-composing
    /// the system prompt (`PromptComposition::Extend|Full`, `AGENTS.md`, preloaded `skills`)
    /// and applying the Agent's declared `tools` / `disallowedTools` / `effort` via Solaris `Directive`.
    pub async fn switch_agent(&self, agent_selector: &str) -> anyhow::Result<String> {
        self.switch_agent_for(None, agent_selector).await
    }

    pub async fn switch_agent_for(
        &self,
        session_id: Option<&str>,
        agent_selector: &str,
    ) -> anyhow::Result<String> {
        let (selected_name, _) = self
            .switch_agent_with_watermark(session_id, agent_selector, None)
            .await?;
        Ok(selected_name)
    }

    pub async fn switch_agent_with_watermark(
        &self,
        session_id: Option<&str>,
        agent_selector: &str,
        watermark: Option<ControlWatermark>,
    ) -> anyhow::Result<(String, ControlApplyOutcome)> {
        let state = self.session_state(session_id).await?;
        let _guard = state.control_mutex.lock().await;
        if !state
            .control_watermarks
            .lock()
            .accept(ControlDomain::Agent, watermark)
        {
            let cur = state.active_agent.read().selector_identity();
            return Ok((cur, ControlApplyOutcome::Superseded));
        }

        let effective_behavior = state
            .pending_controls
            .lock()
            .behavior
            .unwrap_or_else(|| *state.behavior.read());
        if effective_behavior.locks_primary_agent() {
            anyhow::bail!(
                "Cannot switch foreground agent while {} behavior is active (switch to another behavior first)",
                effective_behavior.display_label()
            );
        }
        let trimmed = agent_selector.trim();
        let def = resolve_agent_selector(trimmed, &state.cwd).or_else(|err| {
            state
                .agent_defs
                .read()
                .iter()
                .find(|d| d.name == trimmed || d.selector_identity() == trimmed)
                .cloned()
                .ok_or(err)
        })?;

        let issues = def.primary_agent_issues();
        if !issues.is_empty() {
            let reasons: Vec<&str> = issues.into_iter().map(|i| i.message()).collect();
            anyhow::bail!(
                "agent '{}' cannot be selected as primary agent: {}",
                def.name,
                reasons.join(", ")
            );
        }

        let selected_name = def.selector_identity();
        // Stage BEFORE checking active state so an idle boundary racing with us sees it.
        state.pending_controls.lock().agent = Some(def);

        if !is_root_conversation_active(&state.session) {
            let staged = std::mem::take(&mut *state.pending_controls.lock());
            commit_control_updates_locked(&state, &self.event_tx, staged, None, false).await?;
        }
        Ok((selected_name, ControlApplyOutcome::AppliedOrStaged))
    }

    pub async fn switch_behavior(&self, behavior: BehaviorId) -> anyhow::Result<()> {
        self.switch_behavior_for(None, behavior).await
    }

    pub async fn switch_behavior_for(
        &self,
        session_id: Option<&str>,
        behavior: BehaviorId,
    ) -> anyhow::Result<()> {
        let _ = self
            .switch_behavior_with_watermark(session_id, behavior, None)
            .await?;
        Ok(())
    }

    pub async fn switch_behavior_with_watermark(
        &self,
        session_id: Option<&str>,
        behavior: BehaviorId,
        watermark: Option<ControlWatermark>,
    ) -> anyhow::Result<ControlApplyOutcome> {
        let state = self.session_state(session_id).await?;
        let _guard = state.control_mutex.lock().await;
        if !state
            .control_watermarks
            .lock()
            .accept(ControlDomain::Behavior, watermark)
        {
            return Ok(ControlApplyOutcome::Superseded);
        }
        validate_behavior_transition(&state, behavior)?;

        state.pending_controls.lock().behavior = Some(behavior);

        if !is_root_conversation_active(&state.session) {
            let staged = std::mem::take(&mut *state.pending_controls.lock());
            commit_control_updates_locked(&state, &self.event_tx, staged, None, false).await?;
        }
        Ok(ControlApplyOutcome::AppliedOrStaged)
    }

    pub(super) async fn apply_behavior_transition(
        &self,
        state: &ActiveSessionState,
        behavior: BehaviorId,
        plan_approved: bool,
        prefer_steer_if_active: bool,
    ) -> anyhow::Result<()> {
        let _guard = state.control_mutex.lock().await;
        // Clear any conflicting staged behavior when applying an authoritative transition
        // (such as immediate Plan approval unlock via Solaris `steer`).
        state.pending_controls.lock().behavior = None;
        commit_control_updates_locked(
            state,
            &self.event_tx,
            PendingControlUpdates {
                behavior: Some(behavior),
                ..Default::default()
            },
            Some(plan_approved),
            prefer_steer_if_active,
        )
        .await
    }

    pub async fn set_permission_mode(&self, mode: PermissionMode) -> anyhow::Result<()> {
        self.set_permission_mode_for(None, mode).await
    }

    pub async fn set_permission_mode_for(
        &self,
        session_id: Option<&str>,
        mode: PermissionMode,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        *state.gate.permission_mode.write() = mode;
        state.gate.bump_permission_mode_epoch();
        if mode != PermissionMode::AlwaysApprove {
            *state.gate.allow_all_edits_in_session.write() = false;
        }
        let meta_snapshot = {
            let mut meta = state.meta.write();
            meta.permission_mode = mode;
            meta.clone()
        };
        persist_session_metadata(&state.session, &meta_snapshot).await;
        let _ = self.event_tx.send_for(
            &state.session_id,
            RuntimeEvent::PermissionModeChanged {
                session_id: state.session_id.clone(),
                mode,
            },
        );
        Ok(())
    }

    pub async fn resolve_interaction(
        &self,
        interaction_id: &str,
        resolution: InteractionResolution,
    ) -> anyhow::Result<()> {
        self.resolve_interaction_for(None, interaction_id, resolution)
            .await
    }

    pub async fn resolve_interaction_for(
        &self,
        session_id: Option<&str>,
        interaction_id: &str,
        resolution: InteractionResolution,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        if let InteractionResolution::PlanApproval {
            outcome,
            feedback,
            submission_id,
            decision_id,
        } = resolution
        {
            // Runtime-owned retained-plan review has no Solaris interaction record.
            let pending_review = state
                .gate
                .pending_plan_review
                .lock()
                .as_ref()
                .filter(|review| review.interaction_id == interaction_id)
                .cloned();
            if let Some(review) = pending_review {
                state.gate.pending_plan_review.lock().take();
                if let Some(sub) = submission_id
                    && sub != review.submission_id
                {
                    anyhow::bail!(
                        "stale Plan review decision: expected submission {}, got {sub}",
                        review.submission_id
                    );
                }
                let decision_id = decision_id
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| format!("plan-review-{}", review.submission_id));
                let receipt = apply_plan_decision(
                    &state,
                    outcome,
                    feedback,
                    review.submission_id,
                    decision_id,
                )?;
                if outcome == PlanApprovalOutcome::Approved {
                    *state.plan_approved.write() = true;
                    let _ = self
                        .apply_behavior_transition(&state, BehaviorId::Normal, true, true)
                        .await;
                }
                let _ = self.event_tx.send_for(
                    &state.session_id,
                    RuntimeEvent::InteractionSettled {
                        interaction_id: interaction_id.to_owned(),
                        status: "resolved".to_owned(),
                    },
                );
                let _ = self.event_tx.send_for(
                    &state.session_id,
                    RuntimeEvent::PlanDecisionAccepted {
                        session_id: state.session_id.clone(),
                        receipt,
                    },
                );
                publish_behavior_availability(&state, &self.event_tx);
                if outcome == PlanApprovalOutcome::Approved {
                    let _ = flush_pending_controls_if_idle(&state, &self.event_tx).await;
                    let mut opts = DirectiveOptions::new();
                    opts.conversation_id = Some("main".to_owned());
                    let _ = state
                        .session
                        .directive(
                            "followUp",
                            vec![json!({
                                "type": "message",
                                "content": [{"type": "text", "text": "Implement the approved plan."}],
                            })],
                            opts,
                        )
                        .await;
                }
                return Ok(());
            }

            let current = state
                .gate
                .retained_plan
                .read()
                .as_ref()
                .map(|plan| (plan.submission_id, plan.decision_id.clone()))
                .ok_or_else(|| anyhow::anyhow!("No retained plan for interaction"))?;
            if let Some(sub) = submission_id
                && sub != current.0
            {
                anyhow::bail!(
                    "stale Plan decision: expected submission {}, got {sub}",
                    current.0
                );
            }
            let decision_id = decision_id
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| format!("plan-decision-{}", current.0));
            let receipt = apply_plan_decision(
                &state,
                outcome,
                feedback.clone(),
                current.0,
                decision_id.clone(),
            )?;
            let payload = match outcome {
                PlanApprovalOutcome::Approved => json!({
                    "approved": true,
                    "plan_outcome": "approved",
                    "submission_id": current.0,
                    "decision_id": decision_id,
                    "feedback": feedback,
                }),
                PlanApprovalOutcome::Cancelled => json!({
                    "approved": false,
                    "reason": feedback.clone().unwrap_or_else(|| "Revise plan".to_owned()),
                    "plan_outcome": "cancelled",
                    "submission_id": current.0,
                    "decision_id": decision_id,
                    "feedback": feedback,
                }),
                PlanApprovalOutcome::Abandoned => json!({
                    "approved": false,
                    "reason": "Plan abandoned",
                    "plan_outcome": "abandoned",
                    "submission_id": current.0,
                    "decision_id": decision_id,
                    "feedback": feedback,
                }),
                PlanApprovalOutcome::Deferred => json!({
                    "approved": false,
                    "reason": "Plan deferred",
                    "plan_outcome": "deferred",
                    "submission_id": current.0,
                    "decision_id": decision_id,
                    "feedback": feedback,
                }),
            };
            if outcome == PlanApprovalOutcome::Approved {
                *state.plan_approved.write() = true;
                // Unlock write tools immediately on the active turn via Solaris `steer`
                // directive while transitioning out of read-only Plan gating.
                let _ = self
                    .apply_behavior_transition(&state, BehaviorId::Normal, true, true)
                    .await;
            }
            state
                .session
                .interactions()
                .resolve(interaction_id, payload)
                .await
                .map_err(|e| anyhow::anyhow!("resolve interaction failed: {e}"))?;
            if outcome == PlanApprovalOutcome::Deferred {
                // A deferred live approval ends the current turn without resampling the
                // implementation step. The candidate stays retained and unapproved.
                let deferred_turn = state
                    .session
                    .turns(Some("main"))
                    .ok()
                    .and_then(|turns| {
                        turns
                            .into_iter()
                            .rev()
                            .find(|turn| turn["status"].as_str() == Some("running"))
                            .and_then(|turn| turn["turnId"].as_str().map(str::to_owned))
                    });
                *state.deferred_turn_id.lock() = deferred_turn;
                let mut opts = DirectiveOptions::new();
                opts.conversation_id = Some("main".to_owned());
                opts.cascade_children = false;
                opts.cancel_running_tools = true;
                opts.request_id = Some(format!("plan-defer-{interaction_id}"));
                if state
                    .session
                    .directive("cancel", Vec::new(), opts)
                    .await
                    .is_err()
                {
                    state.deferred_turn_id.lock().take();
                }
            }
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::PlanDecisionAccepted {
                    session_id: state.session_id.clone(),
                    receipt,
                },
            );
            publish_behavior_availability(&state, &self.event_tx);
            return Ok(());
        }
        let interaction_is_main = state
            .session
            .interactions()
            .list_pending(None)
            .ok()
            .and_then(|items| {
                items
                    .into_iter()
                    .find(|item| {
                        item.get("interactionId").and_then(Value::as_str) == Some(interaction_id)
                    })
                    .and_then(|item| {
                        item.get("conversationId")
                            .and_then(Value::as_str)
                            .map(|cid| cid == "main")
                    })
            })
            .unwrap_or(true);
        let mut switched_root_mode: Option<PermissionMode> = None;
        let payload = match resolution {
            InteractionResolution::ToolApproval {
                approved,
                remember_rule,
                switch_mode,
                feedback,
            } => {
                if let Some(rule) = remember_rule {
                    if rule == crate::permission::ALLOW_EDITS_SESSION_OPTION_ID {
                        if interaction_is_main {
                            *state.gate.allow_all_edits_in_session.write() = true;
                        }
                    } else {
                        state.gate.permission_rules.write().allow.push(rule);
                    }
                }
                if interaction_is_main
                    && let Some(next_mode) = switch_mode
                {
                    *state.gate.permission_mode.write() = next_mode;
                    state.gate.bump_permission_mode_epoch();
                    if next_mode != PermissionMode::AlwaysApprove {
                        *state.gate.allow_all_edits_in_session.write() = false;
                    }
                    switched_root_mode = Some(next_mode);
                }
                if approved {
                    json!({ "approved": true })
                } else {
                    json!({ "approved": false, "reason": feedback.unwrap_or_else(|| "User rejected tool call".into()) })
                }
            }
            InteractionResolution::AskUser { answer } => json!({ "answer": answer }),
            InteractionResolution::PlanApproval { .. } => unreachable!("handled above"),
        };
        state
            .session
            .interactions()
            .resolve(interaction_id, payload)
            .await
            .map_err(|e| anyhow::anyhow!("resolve interaction failed: {e}"))?;
        if let Some(next_mode) = switched_root_mode {
            let meta_snapshot = {
                let mut meta = state.meta.write();
                meta.permission_mode = next_mode;
                meta.clone()
            };
            persist_session_metadata(&state.session, &meta_snapshot).await;
            let _ = self.event_tx.send_for(
                &state.session_id,
                RuntimeEvent::PermissionModeChanged {
                    session_id: state.session_id.clone(),
                    mode: next_mode,
                },
            );
        }
        publish_behavior_availability(&state, &self.event_tx);
        Ok(())
    }

    /// Execute a host `/goal` command directly against the addressed session's `GoalState`.
    ///
    /// Supports `set <objective>`, `edit <objective>`, `budget <tokens|none>`,
    /// `pause`, `resume`/`restart`, `clear`, and `status`.
    pub async fn execute_goal_slash_for(
        &self,
        session_id: Option<&str>,
        args: &str,
    ) -> anyhow::Result<String> {
        let state = self.session_state(session_id).await?;
        let trimmed = args.trim();
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let sub = parts.next().unwrap_or_default().to_ascii_lowercase();
        let rest = parts.next().map(str::trim).unwrap_or_default();

        match sub.as_str() {
            "" | "status" => {
                let current = state.goal.read().clone();
                match current {
                    Some(g) => {
                        let status = match g.status {
                            GoalStatus::Active => "active",
                            GoalStatus::Paused => "paused",
                            GoalStatus::Completed => "completed",
                            GoalStatus::Blocked => "blocked",
                        };
                        let budget = g
                            .token_budget
                            .map(|b| format!(" · budget {b} tokens"))
                            .unwrap_or_default();
                        Ok(format!("Goal ({status}): {}{budget}", g.objective))
                    }
                    None => Ok("No active Goal in this session.".to_owned()),
                }
            }
            "set" => {
                if rest.is_empty() {
                    anyhow::bail!("Goal objective must not be empty. Usage: /goal set <objective>");
                }
                let cur_behavior = *state.behavior.read();
                if cur_behavior == BehaviorId::Orchestrator {
                    // Preserve Orchestrator coordinator prompt and restricted toolset while
                    // layering Goal autonomous continuation (`settlePolicy = "goal"`).
                    validate_behavior_transition(&state, BehaviorId::Goal)?;
                } else if cur_behavior != BehaviorId::Goal {
                    self.switch_behavior_for(session_id, BehaviorId::Goal)
                        .await?;
                } else {
                    validate_behavior_transition(&state, BehaviorId::Goal)?;
                }
                let baseline_usage = read_goal_usage_totals(&state.session);
                let next = GoalState::new_with_baseline_usage(rest.to_owned(), None, baseline_usage);
                self.set_goal_for(session_id, Some(next)).await?;
                if !is_root_conversation_active(&state.session)
                    && !has_pending_main_interaction(&state.session)
                {
                    let start_prompt = format!(
                        "[Goal Started]\nObjective: {rest}\n\
                         Begin working toward this objective now. Execute concrete steps and verify your results before calling `update_goal` with `status = \"completed\"`."
                    );
                    let mut post_opts = PostToInboxOptions::new("goal", start_prompt);
                    post_opts.conversation_id = Some("main".to_owned());
                    post_opts.coalesce_key = Some("goal:start".to_owned());
                    post_opts.wake = Some("always".to_owned());
                    let _ = state.session.post_to_inbox(post_opts).await;
                }
                Ok(format!("Goal set: {rest}"))
            }
            "edit" => {
                if rest.is_empty() {
                    anyhow::bail!(
                        "Goal objective must not be empty. Usage: /goal edit <objective>"
                    );
                }
                let mut current = state
                    .goal
                    .read()
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No Goal exists. Use /goal set to create one."))?;
                current.objective = rest.to_owned();
                self.set_goal_for(session_id, Some(current)).await?;
                Ok(format!("Goal updated: {rest}"))
            }
            "budget" => {
                if rest.is_empty() {
                    anyhow::bail!("Usage: /goal budget <tokens|none>");
                }
                let mut current = state
                    .goal
                    .read()
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No Goal exists. Use /goal set to create one."))?;
                let next_budget = if rest.eq_ignore_ascii_case("none")
                    || rest.eq_ignore_ascii_case("unlimited")
                {
                    None
                } else {
                    let tokens = rest
                        .replace([',', '_'], "")
                        .parse::<u64>()
                        .map_err(|_| anyhow::anyhow!("Invalid token budget: {rest}"))?;
                    if tokens == 0 {
                        anyhow::bail!("Token budget must be greater than zero (or 'none').");
                    }
                    Some(tokens)
                };
                current.token_budget = next_budget;
                self.set_goal_for(session_id, Some(current)).await?;
                Ok(match next_budget {
                    Some(b) => format!("Goal token budget set to {b} tokens."),
                    None => "Goal token budget cleared (unlimited).".to_owned(),
                })
            }
            "pause" => {
                let mut current = state
                    .goal
                    .read()
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No active Goal to pause."))?;
                current.pause("Paused by user");
                self.set_goal_for(session_id, Some(current)).await?;
                Ok("Goal paused.".to_owned())
            }
            "resume" | "restart" => {
                let mut current = state
                    .goal
                    .read()
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No Goal to resume. Use /goal set first."))?;
                let cur_behavior = *state.behavior.read();
                if cur_behavior == BehaviorId::Orchestrator {
                    validate_behavior_transition(&state, BehaviorId::Goal)?;
                } else if cur_behavior != BehaviorId::Goal {
                    self.switch_behavior_for(session_id, BehaviorId::Goal)
                        .await?;
                } else {
                    validate_behavior_transition(&state, BehaviorId::Goal)?;
                }
                current.status = GoalStatus::Active;
                current.blocker = None;
                current.consecutive_stalls = 0;
                current.record_session_usage(&read_goal_usage_totals(&state.session));
                current.touch();
                let objective = current.objective.clone();
                self.set_goal_for(session_id, Some(current)).await?;
                if !is_root_conversation_active(&state.session)
                    && !has_pending_main_interaction(&state.session)
                {
                    let resume_prompt = format!(
                        "[Goal Resumed]\nObjective: {objective}\n\
                         Resume pursuing this objective from current workspace evidence. Execute the next concrete step and verify before calling `update_goal` with `status = \"completed\"`."
                    );
                    let mut post_opts = PostToInboxOptions::new("goal", resume_prompt);
                    post_opts.conversation_id = Some("main".to_owned());
                    post_opts.coalesce_key = Some("goal:resume".to_owned());
                    post_opts.wake = Some("always".to_owned());
                    let _ = state.session.post_to_inbox(post_opts).await;
                }
                Ok("Goal resumed.".to_owned())
            }
            "clear" => {
                self.set_goal_for(session_id, None).await?;
                Ok("Goal cleared.".to_owned())
            }
            other => anyhow::bail!(
                "Unknown /goal subcommand: {other}. Use set, edit, budget, pause, resume, status, or clear."
            ),
        }
    }

    pub async fn set_goal(&self, goal: Option<GoalState>) -> anyhow::Result<()> {
        self.set_goal_for(None, goal).await
    }

    pub async fn set_goal_for(
        &self,
        session_id: Option<&str>,
        goal: Option<GoalState>,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let is_active_goal = goal
            .as_ref()
            .is_some_and(|g| g.status == GoalStatus::Active);
        if is_active_goal {
            state.gate.reset_goal_progress_baseline();
        }
        replace_session_goal(&state.session, &state.goal, goal.clone()).await;
        let meta_snapshot = {
            let mut meta = state.meta.write();
            meta.goal_state = goal.clone();
            meta.updated_at_ms = chrono::Utc::now().timestamp_millis();
            meta.clone()
        };
        persist_session_metadata(&state.session, &meta_snapshot).await;
        if let Some(ref active_goal) = goal
            && is_active_goal
        {
            let title_model = self.config.read().session_title_model.clone();
            seed_and_spawn_session_title(
                &state.session_id,
                &state.session,
                &state.meta,
                &state.title_generation_claimed,
                &state.title_persist_mutex,
                &self.event_tx.scoped(&state.session_id),
                title_model,
                &active_goal.objective,
            )
            .await;
        }
        let target_preset = if is_active_goal { "goal" } else { "hooks" };
        let allow_ask_user = if is_active_goal {
            false
        } else {
            allow_ask_user_for_behavior(*state.behavior.read())
        };
        let control = if is_root_conversation_active(&state.session) {
            "steer"
        } else {
            "followUp"
        };
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some("main".to_owned());
        let _ = state
            .session
            .directive(
                control,
                vec![
                    json!({"type": "settlePolicy", "preset": target_preset}),
                    json!({"type": "allowAskUser", "allowAskUser": allow_ask_user}),
                ],
                opts,
            )
            .await;
        let _ = self
            .event_tx
            .send_for(&state.session_id, RuntimeEvent::GoalUpdated(goal));
        Ok(())
    }

    /// Return the latest retained Plan artifact & approval status for `/plan` inspection.
    pub async fn retained_plan_state(&self) -> Option<RetainedPlanState> {
        self.retained_plan_state_for(None).await
    }

    pub async fn retained_plan_state_for(
        &self,
        session_id: Option<&str>,
    ) -> Option<RetainedPlanState> {
        let state = self.resolve_optional_session(session_id).await?;
        let val = state.gate.retained_plan.read().clone();
        val
    }

    /// Re-open approval for a retained (deferred) Plan candidate without creating a
    /// new submission or changing the frozen artifact identity.
    pub async fn review_retained_plan_for(
        &self,
        session_id: Option<&str>,
        submission_id: u64,
        request_decision_id: &str,
    ) -> anyhow::Result<()> {
        let state = self.session_state(session_id).await?;
        let plan = state
            .gate
            .retained_plan
            .read()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("No retained plan in active session"))?;
        anyhow::ensure!(
            plan.submission_id == submission_id,
            "stale retained Plan review: expected submission {}, got {submission_id}",
            plan.submission_id
        );
        anyhow::ensure!(
            plan.approved != Some(true),
            "retained Plan submission {} is already approved",
            plan.submission_id
        );
        let existing = {
            let guard = state.gate.pending_plan_review.lock();
            guard.as_ref().and_then(|review| {
                (review.submission_id == submission_id
                    && review.request_decision_id == request_decision_id)
                    .then(|| review.clone())
            })
        };
        let review = if let Some(existing) = existing {
            existing
        } else {
            let review = PendingPlanReview {
                interaction_id: format!("plan-review-{}", uuid::Uuid::now_v7()),
                request_decision_id: request_decision_id.to_owned(),
                submission_id: plan.submission_id,
                artifact_revision: plan.artifact_revision,
                artifact_hash: plan.artifact_hash.clone(),
                tool_call_id: plan.call_ref.clone(),
                plan_content: plan.plan_content.clone(),
            };
            *state.gate.pending_plan_review.lock() = Some(review.clone());
            review
        };
        let _ = self.event_tx.send_for(
            &state.session_id,
            RuntimeEvent::InteractionRequested(InteractionPrompt::PlanApproval {
                interaction_id: review.interaction_id.clone(),
                conversation_id: "main".to_owned(),
                tool_call_id: review.tool_call_id.clone(),
                plan_markdown: review.plan_content.clone(),
                is_amendment: false,
                submission_id: review.submission_id,
                artifact_revision: review.artifact_revision,
                artifact_hash: review.artifact_hash.clone(),
            }),
        );
        Ok(())
    }

}

pub(super) fn has_pending_main_interaction(session: &Session) -> bool {
    session
        .interactions()
        .list_pending(Some("main"))
        .ok()
        .is_some_and(|items| !items.is_empty())
}

pub(super) fn interaction_metadata<'a>(item: &'a Value, key: &str) -> Option<&'a Value> {
    let payload_key = format!("/payload/metadata/{key}");
    let meta_key = format!("/metadata/{key}");
    item.pointer(&payload_key)
        .or_else(|| item.pointer(&meta_key))
        .or_else(|| item.get(key))
}

pub(super) fn parse_plan_control_args(arguments: &Value) -> Option<Value> {
    match arguments {
        Value::String(raw) => serde_json::from_str(raw).ok(),
        Value::Object(_) => Some(arguments.clone()),
        _ => None,
    }
}

pub(super) fn reconstruct_retained_plan_state(session: &Session) -> Option<RetainedPlanState> {
    let messages = session.messages(Some("main")).ok()?;
    let mut tool_results: HashMap<String, bool> = HashMap::new();
    for msg in &messages {
        if msg["role"].as_str() == Some("tool")
            && let Some(cr) = msg["callRef"].as_str()
        {
            tool_results.insert(
                cr.to_owned(),
                msg["isError"].as_bool().unwrap_or(false),
            );
        }
    }
    let mut retained: Option<RetainedPlanState> = None;
    for msg in &messages {
        let Some(tcs) = msg["toolCalls"].as_array() else {
            continue;
        };
        for tc in tcs {
            if tc["name"].as_str() != Some("plan_control") {
                continue;
            }
            let Some(args) = parse_plan_control_args(&tc["arguments"]) else {
                continue;
            };
            let action = args["action"].as_str().unwrap_or_default();
            let call_ref = tc["callRef"]
                .as_str()
                .or_else(|| tc["id"].as_str())
                .unwrap_or_default()
                .to_owned();
            match action {
                "submit" | "amend" => {
                    let plan_md = args["plan"].as_str().unwrap_or_default();
                    if plan_md.trim().is_empty() {
                        continue;
                    }
                    let next_sub = retained.as_ref().map_or(1, |p| p.submission_id + 1);
                    let next_rev = retained
                        .as_ref()
                        .map_or(1, |p| p.artifact_revision + 1);
                    let hash = blake3::hash(plan_md.as_bytes()).to_hex().to_string();
                    retained = Some(RetainedPlanState {
                        submission_id: next_sub,
                        decision_id: format!("plan-dec-{next_sub}"),
                        artifact_revision: next_rev,
                        artifact_hash: hash,
                        call_ref,
                        plan_content: plan_md.to_owned(),
                        completion_report: None,
                        approved: None,
                        feedback: None,
                        accepted_decision: None,
                    });
                }
                "complete" => {
                    if let Some(ref mut plan) = retained {
                        let report = args["report"].as_str().unwrap_or_default();
                        if !report.is_empty()
                            && !tool_results.get(&call_ref).copied().unwrap_or(true)
                        {
                            plan.completion_report = Some(report.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let interactions = session
        .interactions()
        .list_all(Some("main"))
        .unwrap_or_default();

    if retained.is_none()
        && let Some(item) = interactions.iter().find(|item| {
            item["status"].as_str() == Some("pending")
                && interaction_metadata(item, "kind").and_then(Value::as_str)
                    == Some("plan_approval")
        })
    {
        let plan_md = interaction_metadata(item, "planMarkdown")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !plan_md.trim().is_empty() {
            let submission_id = interaction_metadata(item, "submissionId")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            let artifact_revision = interaction_metadata(item, "artifactRevision")
                .and_then(Value::as_u64)
                .unwrap_or(submission_id);
            let artifact_hash = interaction_metadata(item, "artifactHash")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| blake3::hash(plan_md.as_bytes()).to_hex().to_string());
            retained = Some(RetainedPlanState {
                submission_id,
                decision_id: format!("plan-dec-{submission_id}"),
                artifact_revision,
                artifact_hash,
                call_ref: item
                    .get("callRef")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                plan_content: plan_md,
                completion_report: None,
                approved: None,
                feedback: None,
                accepted_decision: None,
            });
        }
    }

    if let Some(ref mut plan) = retained {
        for item in &interactions {
            if item["status"].as_str() != Some("resolved") {
                continue;
            }
            let resolution = &item["resolution"];
            let meta_sub = interaction_metadata(item, "submissionId").and_then(Value::as_u64);
            let resolved_sub = resolution.get("submission_id").and_then(Value::as_u64);
            let submission_id = resolved_sub.or(meta_sub).unwrap_or(0);
            if submission_id != plan.submission_id {
                continue;
            }
            let call_ref = item["callRef"].as_str().unwrap_or_default();
            if resolved_sub.is_none()
                && !call_ref.is_empty()
                && !plan.call_ref.is_empty()
                && call_ref != plan.call_ref
            {
                continue;
            }
            let outcome = resolution
                .get("plan_outcome")
                .and_then(Value::as_str)
                .and_then(|value| match value {
                    "approved" => Some(PlanApprovalOutcome::Approved),
                    "cancelled" => Some(PlanApprovalOutcome::Cancelled),
                    "abandoned" => Some(PlanApprovalOutcome::Abandoned),
                    "deferred" => Some(PlanApprovalOutcome::Deferred),
                    _ => None,
                })
                .or_else(|| {
                    resolution
                        .get("approved")
                        .and_then(Value::as_bool)
                        .map(|approved| {
                            if approved {
                                PlanApprovalOutcome::Approved
                            } else {
                                PlanApprovalOutcome::Cancelled
                            }
                        })
                });
            let Some(outcome) = outcome else {
                continue;
            };
            let decision_id = resolution
                .get("decision_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    interaction_metadata(item, "decisionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| plan.decision_id.clone());
            let feedback = resolution
                .get("feedback")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    (outcome == PlanApprovalOutcome::Cancelled)
                        .then(|| {
                            resolution
                                .get("reason")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .flatten()
                });
            let receipt = PlanDecisionReceipt {
                submission_id,
                decision_id: decision_id.clone(),
                action: outcome.action().to_owned(),
                feedback: feedback.clone(),
            };
            plan.decision_id = decision_id;
            plan.feedback = feedback;
            plan.accepted_decision = Some(receipt);
            plan.approved = match outcome {
                PlanApprovalOutcome::Approved => Some(true),
                PlanApprovalOutcome::Deferred => None,
                PlanApprovalOutcome::Cancelled | PlanApprovalOutcome::Abandoned => Some(false),
            };
        }
    }
    retained
}

pub(super) fn apply_plan_decision(
    state: &ActiveSessionState,
    outcome: PlanApprovalOutcome,
    feedback: Option<String>,
    submission_id: u64,
    decision_id: String,
) -> anyhow::Result<PlanDecisionReceipt> {
    let mut slot = state.gate.retained_plan.write();
    let plan = slot
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("No retained plan for decision"))?;
    anyhow::ensure!(
        plan.submission_id == submission_id,
        "stale Plan decision: expected submission {}, got {submission_id}",
        plan.submission_id
    );
    let receipt = PlanDecisionReceipt {
        submission_id,
        decision_id: decision_id.clone(),
        action: outcome.action().to_owned(),
        feedback: feedback.clone(),
    };
    plan.approved = match outcome {
        PlanApprovalOutcome::Approved => Some(true),
        PlanApprovalOutcome::Deferred => None,
        PlanApprovalOutcome::Cancelled | PlanApprovalOutcome::Abandoned => Some(false),
    };
    plan.feedback = feedback;
    plan.decision_id = decision_id;
    plan.accepted_decision = Some(receipt.clone());
    Ok(receipt)
}

pub(super) fn has_pending_plan_approval(session: &Session) -> bool {
    session
        .interactions()
        .list_pending(Some("main"))
        .ok()
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.pointer("/payload/metadata/kind")
                    .or_else(|| item.pointer("/metadata/kind"))
                    .and_then(Value::as_str)
                    == Some("plan_approval")
            })
        })
}

pub(super) fn validate_behavior_transition_parts(
    session: &Session,
    target: BehaviorId,
) -> anyhow::Result<()> {
    if has_pending_plan_approval(session) && target != BehaviorId::Plan {
        anyhow::bail!("Resolve or cancel the pending Plan approval before switching behavior");
    }
    Ok(())
}

pub(super) fn validate_behavior_transition(
    state: &ActiveSessionState,
    target: BehaviorId,
) -> anyhow::Result<()> {
    validate_behavior_transition_parts(&state.session, target)
}

pub(super) fn next_behavior_availability(
    revision_counter: &AtomicU64,
    behavior: &RwLock<BehaviorId>,
    session: &Session,
) -> BehaviorAvailability {
    // Allocate a strictly increasing revision BEFORE reading live inputs so any concurrent
    // later transition always produces a higher revision and wins on the client.
    let revision = revision_counter.fetch_add(1, Ordering::AcqRel) + 1;
    let current = *behavior.read();
    let pending_plan_approval = has_pending_plan_approval(session);
    build_behavior_availability(revision, current, pending_plan_approval)
}

pub(super) fn publish_behavior_availability(state: &ActiveSessionState, event_tx: &RuntimeEventSender) {
    let availability = next_behavior_availability(
        &state.behavior_availability_revision,
        &state.behavior,
        &state.session,
    );
    let _ = event_tx.send_for(
        &state.session_id,
        RuntimeEvent::BehaviorAvailabilityChanged(availability),
    );
}

/// Commit one or more session control mutations (`model`, `agent`, `behavior`) atomically
/// while holding `state.control_mutex`.
pub(super) async fn commit_control_updates_locked(
    state: &ActiveSessionState,
    event_tx: &RuntimeEventSender,
    updates: PendingControlUpdates,
    plan_approved_override: Option<bool>,
    prefer_steer_if_active: bool,
) -> anyhow::Result<()> {
    if updates.is_empty() && plan_approved_override.is_none() {
        return Ok(());
    }

    if let Some(target_behavior) = updates.behavior
        && plan_approved_override != Some(true)
    {
        validate_behavior_transition(state, target_behavior)?;
    }

    let cur_behavior = *state.behavior.read();
    let cur_agent = state.active_agent.read().clone();
    let cur_model = state.current_model.read().clone();
    let cur_effort = *state.current_effort.read();
    let cur_plan_approved = *state.plan_approved.read();

    let next_behavior = updates.behavior.unwrap_or(cur_behavior);
    let behavior_changed_or_plan_unlock =
        updates.behavior.is_some() || plan_approved_override.is_some();
    let next_plan_approved = plan_approved_override.unwrap_or_else(|| {
        if updates.behavior.is_some() {
            false
        } else {
            cur_plan_approved
        }
    });
    let next_agent = updates.agent.clone().unwrap_or(cur_agent);
    let model_changed_explicit = updates.model.is_some();
    let next_model = updates
        .model
        .as_ref()
        .map(|(m, _)| m.clone())
        .unwrap_or(cur_model);

    // Explicit `/model` switch owns `effort` (preventing concurrent agent frontmatter from
    // clobbering it); standalone `/agent` switch honors frontmatter `effort` when supported.
    let (next_effort, emit_effort) = if let Some((_, explicit_effort)) = &updates.model {
        (*explicit_effort, true)
    } else if updates.preserve_explicit_effort {
        (cur_effort, false)
    } else if let Some(ref def) = updates.agent {
        let mut frontmatter_effort = None;
        if let Some(agent_effort) = def.effort {
            let eff_str: &'static str = agent_effort.into();
            if let Some(parsed) = parse_reasoning_effort(eff_str) {
                let supported = state
                    .live_models
                    .read()
                    .get(&next_model)
                    .is_some_and(|m| m.reasoning_efforts.contains(&parsed));
                if supported {
                    frontmatter_effort = Some(parsed);
                }
            }
        }
        match frontmatter_effort {
            Some(eff) => (Some(eff), true),
            None => (cur_effort, false),
        }
    } else {
        (cur_effort, false)
    };

    let mut actions = Vec::new();
    if model_changed_explicit {
        actions.push(json!({"type": "model", "model": next_model}));
    }
    if emit_effort {
        let effort_val = next_effort.map(|e| json!(e.as_str())).unwrap_or(Value::Null);
        actions.push(json!({"type": "effort", "effort": effort_val}));
    }

    if updates.agent.is_some() || behavior_changed_or_plan_unlock {
        let agents_md_section = state.agents_md_section.read().clone();
        let available_skills = state.available_skills.read().clone();
        let live_models_snap = state.live_models.read().clone();
        let rendered = if next_behavior == BehaviorId::Orchestrator {
            let subagents = state.subagent_entries.read().clone();
            render_orchestrator_system_prompt(
                &state.cwd,
                &subagents,
                agents_md_section.as_deref(),
                state.extra_rules.as_deref(),
                Some(&live_models_snap),
            )
        } else {
            render_agent_system_prompt_with_rules(
                &next_agent,
                PromptAudience::Primary,
                Some(next_behavior),
                &state.cwd,
                &state.template_renderer,
                state.is_non_interactive,
                agents_md_section.as_deref(),
                &available_skills,
                state.extra_rules.as_deref(),
                Some(&live_models_snap),
            )
            .await
        };
        let pkey = preset_key(&next_agent.name, next_behavior);
        let instructions_directive = if state
            .primary_presets
            .read()
            .get(&pkey)
            .is_some_and(|cached| cached == &rendered)
        {
            json!({"type": "instructions", "preset": pkey})
        } else {
            json!({"type": "instructions", "instructions": rendered})
        };
        let tools_for_mode = apply_cli_tool_clamps(
            effective_tools_for_agent_and_behavior(
                &state.all_tool_names,
                &state.read_only_tool_names,
                &next_agent,
                next_behavior,
                next_plan_approved,
            ),
            state.cli_tools.as_deref(),
            state.cli_disallowed_tools.as_deref(),
        );
        actions.push(instructions_directive);
        actions.push(json!({
            "type": "tools",
            "tools": tools_directive_value(&state.all_tool_names, &tools_for_mode),
        }));
    }

    if behavior_changed_or_plan_unlock {
        let has_active_goal = state
            .goal
            .read()
            .as_ref()
            .is_some_and(|g| g.status == GoalStatus::Active);
        let preserve_goal_on_switch = has_active_goal
            && matches!(cur_behavior, BehaviorId::Goal | BehaviorId::Orchestrator)
            && matches!(next_behavior, BehaviorId::Goal | BehaviorId::Orchestrator);
        let allow_ask = if preserve_goal_on_switch {
            false
        } else {
            allow_ask_user_for_behavior(next_behavior)
        };
        let settle_preset = if preserve_goal_on_switch {
            "goal"
        } else {
            settle_preset_for_behavior(next_behavior)
        };
        actions.push(json!({
            "type": "allowAskUser",
            "allowAskUser": allow_ask,
        }));
        actions.push(json!({
            "type": "settlePolicy",
            "preset": settle_preset,
        }));
    }

    let control = if prefer_steer_if_active && is_root_conversation_active(&state.session) {
        "steer"
    } else {
        "followUp"
    };
    let mut opts = DirectiveOptions::new();
    opts.conversation_id = Some("main".to_owned());
    state
        .session
        .directive(control, actions, opts)
        .await
        .map_err(|e| anyhow::anyhow!("session control directive failed: {e}"))?;

    if model_changed_explicit {
        *state.current_model.write() = next_model.clone();
    }
    if emit_effort {
        *state.current_effort.write() = next_effort;
    }
    let committed_agent_name = if let Some(ref def) = updates.agent {
        let selected_name = def.selector_identity();
        *state.active_agent.write() = def.clone();
        {
            let mut defs = state.agent_defs.write();
            if let Some(existing) = defs.iter_mut().find(|d| d.name == def.name) {
                *existing = def.clone();
            } else {
                defs.push(def.clone());
            }
        }
        Some(selected_name)
    } else {
        None
    };
    let mut paused_goal_on_leave: Option<GoalState> = None;
    if behavior_changed_or_plan_unlock {
        *state.behavior.write() = next_behavior;
        *state.plan_approved.write() = next_plan_approved;
        let leaving_goal_compatible =
            matches!(cur_behavior, BehaviorId::Goal | BehaviorId::Orchestrator)
                && !matches!(next_behavior, BehaviorId::Goal | BehaviorId::Orchestrator);
        if leaving_goal_compatible {
            let mut slot = state.goal.write();
            if let Some(ref mut g) = *slot
                && g.status == GoalStatus::Active
            {
                g.pause("Paused on behavior switch");
                paused_goal_on_leave = Some(g.clone());
            }
        }
    }

    let meta_snapshot = {
        let mut meta = state.meta.write();
        if model_changed_explicit {
            meta.model = Some(next_model.clone());
        }
        if emit_effort {
            meta.reasoning_effort = next_effort;
        }
        if let Some(ref selected_name) = committed_agent_name {
            meta.agent_name = Some(selected_name.clone());
        }
        if behavior_changed_or_plan_unlock {
            meta.behavior = next_behavior;
        }
        if let Some(ref paused_goal) = paused_goal_on_leave {
            meta.goal_state = Some(paused_goal.clone());
        }
        meta.clone()
    };
    persist_session_metadata(&state.session, &meta_snapshot).await;

    if let Some(paused_goal) = paused_goal_on_leave {
        let _ = event_tx.send_for(&state.session_id, RuntimeEvent::GoalUpdated(Some(paused_goal)));
    }
    if behavior_changed_or_plan_unlock {
        let _ = event_tx.send_for(
            &state.session_id,
            RuntimeEvent::BehaviorChanged {
                session_id: state.session_id.clone(),
                behavior: next_behavior,
            },
        );
    }
    let agent_changed = committed_agent_name.is_some();
    if let Some(selected_name) = committed_agent_name {
        let _ = event_tx.send_for(
            &state.session_id,
            RuntimeEvent::AgentChanged {
                session_id: state.session_id.clone(),
                agent_name: selected_name,
            },
        );
    }
    if model_changed_explicit {
        let _ = event_tx.send_for(
            &state.session_id,
            RuntimeEvent::ModelChanged {
                session_id: state.session_id.clone(),
                model_id: next_model,
                effort: next_effort,
            },
        );
    }
    if model_changed_explicit || agent_changed || behavior_changed_or_plan_unlock {
        let ctx = read_context_info(&state.session);
        state
            .gate
            .last_published_context_tokens
            .store(ctx.used, Ordering::Release);
        let _ = event_tx.send_for(&state.session_id, RuntimeEvent::ContextUpdated(ctx));
    }
    publish_behavior_availability(state, event_tx);
    Ok(())
}

fn read_main_committed_binding(
    session: &Arc<Session>,
) -> Option<(String, Option<ReasoningEffort>)> {
    let rec = session.conversation("main").ok()?.record().ok()?;
    let model = rec
        .pointer("/activeBinding/model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let effort = rec
        .pointer("/activeBinding/effort")
        .and_then(Value::as_str)
        .and_then(parse_reasoning_effort);
    Some((model, effort))
}

/// Flush any mid-turn staged `PendingControlUpdates` atomically once `main` reaches `idle`.
pub(super) async fn flush_pending_controls_if_idle(
    state: &ActiveSessionState,
    event_tx: &RuntimeEventSender,
) -> anyhow::Result<()> {
    {
        let mut slot = state.pending_controls.lock();
        if slot.is_empty() {
            if !is_root_conversation_active(&state.session) {
                slot.preserve_explicit_effort = false;
            }
            return Ok(());
        }
    }
    let _guard = state.control_mutex.lock().await;
    if is_root_conversation_active(&state.session) {
        return Ok(());
    }
    let mut staged = {
        let mut slot = state.pending_controls.lock();
        if slot.is_empty() {
            slot.preserve_explicit_effort = false;
            return Ok(());
        }
        std::mem::take(&mut *slot)
    };
    if let Some(target_behavior) = staged.behavior
        && let Err(err) = validate_behavior_transition(state, target_behavior)
    {
        tracing::warn!(
            session_id = %state.session_id,
            target_behavior = ?target_behavior,
            error = %err,
            "dropping staged behavior transition blocked by current runtime guard"
        );
        staged.behavior = None;
        publish_behavior_availability(state, event_tx);
    }
    if staged.is_empty() {
        return Ok(());
    }
    if let Err(err) =
        commit_control_updates_locked(state, event_tx, staged.clone(), None, false).await
    {
        *state.pending_controls.lock() = staged;
        return Err(err);
    }
    Ok(())
}

// Child tool pools are fixed at spawn. A session override also reaches existing
// children, and Inherit restores the user's own restrictions when a Goal appears.
pub(super) async fn sync_goal_read_availability(
    session: &Session,
    goal: &RwLock<Option<GoalState>>,
) -> solaris_agent::Result<()> {
    let availability = if goal.read().is_some() {
        ToolOverrideState::Inherit
    } else {
        ToolOverrideState::Disabled
    };
    session
        .set_overrides(
            SessionOverridesPatch::new().with_tool(GET_GOAL_TOOL_NAME, availability),
            OverrideScope::Memory,
        )
        .await?;
    Ok(())
}

pub(super) async fn replace_session_goal(
    session: &Session,
    goal: &RwLock<Option<GoalState>>,
    next: Option<GoalState>,
) {
    let changed = {
        let mut current = goal.write();
        let changed = current.is_some() != next.is_some();
        *current = next;
        changed
    };
    if changed && let Err(err) = sync_goal_read_availability(session, goal).await {
        tracing::warn!(error = %err, "failed to update get_goal availability");
    }
}

/// When the session is in `BehaviorId::Goal` with no unfinished Goal (`None` or `Completed`),
/// immediately bootstrap an `Active` `GoalState` from the user's non-empty prompt text before
/// model inference begins so the top `[:: Goal: Active]` bar, `/goal status`, and `get_goal`
/// reflect the Goal immediately without waiting for an LLM `create_goal` call. Existing
/// `Active`, `Paused`, or `Blocked` Goals remain untouched.
pub(super) async fn maybe_bootstrap_goal_from_user_prompt(
    state: &ActiveSessionState,
    event_tx: &RuntimeEventSender,
    parts: &[ContentPart],
) {
    if *state.behavior.read() != BehaviorId::Goal {
        return;
    }
    let plain_text: String = parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let objective = plain_text.trim();
    if objective.is_empty() {
        return;
    }
    let was_completed = {
        let slot = state.goal.read();
        match slot.as_ref() {
            None => false,
            Some(g) if g.status == GoalStatus::Completed => true,
            Some(_) => return,
        }
    };
    let baseline_usage = read_goal_usage_totals(&state.session);
    let next = GoalState::new_with_baseline_usage(objective.to_owned(), None, baseline_usage);
    state.gate.reset_goal_progress_baseline();
    replace_session_goal(&state.session, &state.goal, Some(next.clone())).await;
    let meta_snapshot = {
        let mut meta = state.meta.write();
        meta.goal_state = Some(next.clone());
        meta.clone()
    };
    persist_session_metadata(&state.session, &meta_snapshot).await;
    if was_completed {
        let mut opts = DirectiveOptions::new();
        opts.conversation_id = Some("main".to_owned());
        let _ = state
            .session
            .directive(
                "followUp",
                vec![
                    json!({"type": "settlePolicy", "preset": "goal"}),
                    json!({"type": "allowAskUser", "allowAskUser": false}),
                ],
                opts,
            )
            .await;
    }
    let _ = event_tx.send_for(&state.session_id, RuntimeEvent::GoalUpdated(Some(next)));
}

