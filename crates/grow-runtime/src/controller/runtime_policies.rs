//! Solaris SDK provider/profile synthesis, spawn metadata resolver, settle policies, binding fallback, and error policies.

use super::*;


pub(super) fn build_spawn_resolver(
    grow_session_id: String,
    base_cwd: PathBuf,
    config: Arc<RwLock<RuntimeConfig>>,
    live_models: Arc<RwLock<IndexMap<String, ResolvedModelEntry>>>,
    subagent_entries: Arc<RwLock<Vec<SubagentProfileSpec>>>,
) -> ResolveSpawnFn {
    Arc::new(move |ctx: SpawnResolveContext| {
        let grow_session_id = grow_session_id.clone();
        let fallback_cwd = base_cwd.clone();
        let cfg = config.read().clone();
        let models = live_models.read().clone();
        let spec_snapshot = subagent_entries
            .read()
            .iter()
            .find(|s| s.profile_id == ctx.profile_id)
            .cloned();
        let should_isolate = spec_snapshot.as_ref().is_some_and(|s| s.isolate_worktree);
        let canonical_agent_name = spec_snapshot
            .as_ref()
            .map(|s| s.agent_name.clone())
            .unwrap_or_else(|| ctx.profile_id.replace("__", "/"));
        let authored_effort: Option<ReasoningEffort> = spec_snapshot
            .as_ref()
            .and_then(|s| s.definition.effort)
            .and_then(|e| {
                let s: &'static str = e.into();
                parse_reasoning_effort(s)
            });

        Box::pin(async move {
            // 1. Resolve target model & effort BEFORE creating any isolated git worktree so
            //    invalid explicit effort fails fast with zero leaked worktrees.
            let (target_model_key, res_model): (String, Option<String>) =
                if let Some(ref req) = ctx.requested_model {
                    (req.clone(), None)
                } else if let Some(ref sub) = cfg.subagent_model
                    && models.contains_key(sub)
                {
                    (sub.clone(), Some(sub.clone()))
                } else if !ctx.parent_model.is_empty() && models.contains_key(&ctx.parent_model) {
                    (ctx.parent_model.clone(), Some(ctx.parent_model.clone()))
                } else {
                    (resolve_profile_default_model(&cfg, &models), None)
                };

            let supported_efforts: Vec<&'static str> = models
                .get(&target_model_key)
                .map(|m| m.reasoning_efforts.iter().map(|e| e.as_str()).collect())
                .unwrap_or_default();

            let res_effort: EffortOverride = match &ctx.requested_effort {
                EffortOverride::Clear => EffortOverride::Clear,
                EffortOverride::Set(eff) => {
                    if models.contains_key(&target_model_key)
                        && !supported_efforts.contains(&eff.as_str())
                    {
                        let supported_display = if supported_efforts.is_empty() {
                            "none".to_owned()
                        } else {
                            supported_efforts.join(", ")
                        };
                        return Err(solaris_agent::Error::new("effort-not-allowed", 400)
                            .with_details(json!({
                                "message": format!(
                                    "effort-not-allowed: model '{target_model_key}' does not support reasoning effort '{eff}' (supported: {supported_display})"
                                ),
                                "model": target_model_key,
                                "effort": eff,
                                "supportedEfforts": supported_efforts,
                            })));
                    }
                    // Solaris preserves `opts.effort` when `SpawnResolution.effort == Unspecified`.
                    EffortOverride::Unspecified
                }
                EffortOverride::Unspecified => {
                    if let Some(a_eff) = authored_effort
                        && supported_efforts.contains(&a_eff.as_str())
                    {
                        EffortOverride::Set(a_eff.as_str().to_owned())
                    } else if let Some(ref p_eff) = ctx.parent_effort
                        && supported_efforts.contains(&p_eff.as_str())
                    {
                        EffortOverride::Set(p_eff.clone())
                    } else {
                        EffortOverride::Clear
                    }
                }
            };

            // 2. For the root conversation (`main`), the session's live `fallback_cwd` is authoritative
            //    (so `/fork --worktree` never inherits stale `conversation:main.metadata.cwd` from parent).
            let parent_cwd = if ctx.parent_conversation_id == "main" {
                fallback_cwd
            } else {
                ctx.parent_metadata
                    .as_ref()
                    .and_then(|m| m.get("cwd"))
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or(fallback_cwd)
            };

            let (resolved_cwd, isolated_worktree) = if should_isolate {
                if find_git_root_from_path(&parent_cwd).is_ok() {
                    let base_clone = parent_cwd.clone();
                    let child_id = ctx.child_conversation_id.clone();
                    let label = ctx.profile_id.clone();
                    let wt = tokio::task::spawn_blocking(move || {
                        create_isolated_worktree(
                            &base_clone,
                            &child_id,
                            WorktreeKind::Subagent,
                            WorktreeCopyMode::Dirty,
                            WorktreeType::Linked,
                            None,
                            Some(&label),
                        )
                    })
                    .await
                    .map_err(|e| {
                        solaris_agent::Error::new("worktree-creation-failed", 500)
                            .with_details(json!({ "message": format!("worktree task panicked: {e}") }))
                    })?
                    .map_err(|e| {
                        solaris_agent::Error::new("worktree-creation-failed", 500)
                            .with_details(json!({ "message": format!("failed to isolate child worktree: {e}") }))
                    })?;
                    (wt.effective_cwd, true)
                } else {
                    (parent_cwd, false)
                }
            } else {
                (parent_cwd, false)
            };

            let mut resolution = SpawnResolution::new().with_metadata(json!({
                "growSessionId": grow_session_id,
                "parentConversationId": ctx.parent_conversation_id,
                "profileId": ctx.profile_id,
                "agentName": canonical_agent_name,
                "cwd": resolved_cwd.to_string_lossy(),
                "isolatedWorktree": isolated_worktree,
            }));
            if let Some(m) = res_model {
                resolution = resolution.with_model(m);
            }
            match res_effort {
                EffortOverride::Set(eff) => {
                    resolution = resolution.with_effort(eff);
                }
                EffortOverride::Clear => {
                    resolution = resolution.clear_effort();
                }
                EffortOverride::Unspecified => {}
            }
            Ok(Some(resolution))
        })
    })
}

pub(super) fn candidate_reply_text(candidate: &SettleCandidate) -> String {
    match candidate {
        SettleCandidate::Reply { text, .. } => text.clone(),
        SettleCandidate::Contract { output } => output.to_string(),
    }
}

pub(super) fn stop_dispatch_to_settle_decision(
    res: hooks::dispatcher::StopDispatchResult,
    source: &str,
) -> Option<SettleDecision> {
    if let Some(prevent) = res.prevent_continuation {
        return Some(SettleDecision::Pause {
            reason: (!prevent.reason.trim().is_empty()).then_some(prevent.reason),
        });
    }
    if res.wants_continuation() {
        let mut parts: Vec<String> = res
            .blocks
            .into_iter()
            .map(|b| b.reason)
            .filter(|s| !s.trim().is_empty())
            .collect();
        parts.extend(
            res.additional_context
                .into_iter()
                .filter(|s| !s.trim().is_empty()),
        );
        let feedback = if parts.is_empty() {
            "Stop hook requested continuation before settling.".to_owned()
        } else {
            parts.join("\n")
        };
        return Some(SettleDecision::Continue {
            feedback,
            source: Some(source.to_owned()),
        });
    }
    None
}

pub(super) fn build_root_hooks_settle_policy(hooks: Arc<RuntimeHooks>) -> SettlePolicyFn {
    Arc::new(move |ctx: TurnSettleContext| {
        let hooks = Arc::clone(&hooks);
        Box::pin(async move {
            let candidate_text = candidate_reply_text(&ctx.candidate);
            // Pass `None` so `RuntimeHooks::check_stop` uses the session's live `cwd` rather than
            // potentially stale `conversation:main.metadata.cwd` after `/fork --worktree`.
            let stop_res = hooks
                .check_stop(
                    &ctx.session_id,
                    Some(candidate_text),
                    ctx.bounce_count > 0,
                    None,
                )
                .await;
            if let Some(decision) = stop_dispatch_to_settle_decision(stop_res, "hook:stop") {
                return Ok(decision);
            }
            Ok(SettleDecision::Settle {
                normalized_output: None,
            })
        })
    })
}

pub(super) fn build_root_goal_settle_policy(
    hooks: Arc<RuntimeHooks>,
    draft_queue: Arc<RwLock<DraftQueue>>,
    goal_state: Arc<RwLock<Option<GoalState>>>,
    meta: Arc<RwLock<GrowSessionMeta>>,
    gate: Arc<LiveToolGateState>,
    event_tx: RuntimeEventSender,
) -> SettlePolicyFn {
    Arc::new(move |ctx: TurnSettleContext| {
        let hooks = Arc::clone(&hooks);
        let draft_queue = Arc::clone(&draft_queue);
        let goal_state = Arc::clone(&goal_state);
        let meta = Arc::clone(&meta);
        let gate = Arc::clone(&gate);
        let event_tx = event_tx.clone();
        Box::pin(async move {
            let candidate_text = candidate_reply_text(&ctx.candidate);
            let stop_res = hooks
                .check_stop(
                    &ctx.session_id,
                    Some(candidate_text),
                    ctx.bounce_count > 0,
                    None,
                )
                .await;
            if let Some(decision) = stop_dispatch_to_settle_decision(stop_res, "hook:stop") {
                return Ok(decision);
            }

            // Always allow queued user input to take precedence at the idle boundary.
            if !draft_queue.read().snapshot().items.is_empty() {
                return Ok(SettleDecision::Settle {
                    normalized_output: None,
                });
            }

            // Never mutate `GoalState` (no double-counting `continuation_turns_used`) once the
            // per-turn bounce ceiling has been reached — let the post-idle handler evaluate once.
            if ctx.bounce_count >= ctx.max_settle_bounces {
                return Ok(SettleDecision::Settle {
                    normalized_output: None,
                });
            }

            // Optional, fail-open, single-bounce Goal completion critic (`ctx.probe()`, same model,
            // bounded 12s timeout, zero `SidebandCommit`) when the model claims `Completed`.
            let completed_goal_for_critic = {
                let guard = goal_state.read();
                guard
                    .as_ref()
                    .filter(|g| g.status == GoalStatus::Completed)
                    .cloned()
            };
            if let Some(completed_goal) = completed_goal_for_critic {
                if gate.goal_verify_completion_enabled()
                    && ctx.bounce_count == 0
                    && !*ctx.cancel.borrow()
                    && let GoalCriticVerdict::NeedsEvidence(missing) =
                        evaluate_goal_completion_critic(&ctx, &completed_goal, GOAL_CRITIC_TIMEOUT)
                            .await
                {
                    let updated_goal = {
                        let mut guard = goal_state.write();
                        if let Some(ref mut g) = *guard
                            && g.status == GoalStatus::Completed
                        {
                            g.status = GoalStatus::Active;
                            g.summary = Some(format!("Completion audit requested evidence: {missing}"));
                        }
                        guard.clone()
                    };
                    let meta_snap = {
                        let mut m = meta.write();
                        m.goal_state = updated_goal.clone();
                        m.clone()
                    };
                    let session_opt = gate.session_weak.read().upgrade();
                    if let Some(session) = session_opt {
                        persist_session_metadata(&session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(updated_goal));
                    return Ok(SettleDecision::Continue {
                        feedback: format!(
                            "[Goal Completion Verification]\nThe read-only completion audit flagged missing evidence:\n{missing}\n\n\
                             Run concrete verification commands or finish the missing work, then call `update_goal` with `status = \"completed\"`."
                        ),
                        source: Some("goal:critic".to_owned()),
                    });
                }
                return Ok(SettleDecision::Settle {
                    normalized_output: None,
                });
            }

            let spent_tokens = gate
                .session_weak
                .read()
                .upgrade()
                .and_then(|s| s.usage(None, None).ok())
                .map(|u| parse_total_tokens(&u))
                .unwrap_or(0);
            let made_progress = gate.consume_goal_progress();

            let decision = {
                let mut guard = goal_state.write();
                if let Some(ref mut goal) = *guard {
                    if goal.status == GoalStatus::Active {
                        Some(evaluate_idle_continuation(
                            goal,
                            false,
                            false,
                            spent_tokens,
                            made_progress,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            match decision {
                Some(ContinuationDecision::Continue { prompt }) => {
                    let updated_goal = goal_state.read().clone();
                    let meta_snap = {
                        let mut m = meta.write();
                        m.goal_state = updated_goal.clone();
                        m.clone()
                    };
                    let session_opt = gate.session_weak.read().upgrade();
                    if let Some(session) = session_opt {
                        persist_session_metadata(&session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(updated_goal));
                    Ok(SettleDecision::Continue {
                        feedback: prompt,
                        source: Some("goal".to_owned()),
                    })
                }
                Some(ContinuationDecision::AutoPaused { reason }) => {
                    tracing::info!(
                        session_id = %ctx.session_id,
                        reason = %reason,
                        "Goal auto-paused/blocked at settle boundary; settling turn cleanly to idle"
                    );
                    let updated_goal = goal_state.read().clone();
                    let meta_snap = {
                        let mut m = meta.write();
                        m.goal_state = updated_goal.clone();
                        m.clone()
                    };
                    let session_opt = gate.session_weak.read().upgrade();
                    if let Some(session) = session_opt {
                        persist_session_metadata(&session, &meta_snap).await;
                    }
                    let _ = event_tx.send(RuntimeEvent::GoalUpdated(updated_goal));
                    // Settle cleanly to `idle` rather than Solaris `SettleDecision::Pause` so the
                    // turn emits `TurnCompleted`, ordinary user input stays unblocked, and an
                    // explicit `/goal resume` can wake `main` cleanly.
                    Ok(SettleDecision::Settle {
                        normalized_output: None,
                    })
                }
                Some(ContinuationDecision::NoOp) | None => Ok(SettleDecision::Settle {
                    normalized_output: None,
                }),
            }
        })
    })
}

pub(super) fn build_subagent_stop_settle_policy(
    hooks: Arc<RuntimeHooks>,
    agent_type: String,
) -> SettlePolicyFn {
    Arc::new(move |ctx: TurnSettleContext| {
        let hooks = Arc::clone(&hooks);
        let agent_type = agent_type.clone();
        Box::pin(async move {
            let cwd_override = ctx
                .conversation_metadata
                .as_ref()
                .and_then(|m| m.get("cwd"))
                .and_then(Value::as_str)
                .map(PathBuf::from);
            let candidate_text = candidate_reply_text(&ctx.candidate);
            let stop_res = hooks
                .check_subagent_stop(
                    &ctx.session_id,
                    &ctx.conversation_id,
                    &agent_type,
                    Some(candidate_text),
                    ctx.bounce_count > 0,
                    cwd_override.as_deref(),
                )
                .await;
            if let Some(decision) = stop_dispatch_to_settle_decision(stop_res, "hook:subagent_stop")
            {
                return Ok(decision);
            }
            Ok(SettleDecision::Settle {
                normalized_output: None,
            })
        })
    })
}

/// Solaris forbids auth & hop-by-hop headers inside `provider.endpoint.headers` because
/// credentials and framing are managed via `provider.auth` and the HTTP transport.
pub(super) const RESERVED_ENDPOINT_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "content-type",
    "accept",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "proxy-connection",
    "proxy-authorization",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "expect",
];

pub(super) fn sanitize_endpoint_headers(
    headers: &IndexMap<String, String>,
) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    let mut seen_lower = HashSet::new();
    for (name, raw_val) in headers {
        let lower = name.trim().to_ascii_lowercase();
        if lower.is_empty()
            || RESERVED_ENDPOINT_HEADERS.contains(&lower.as_str())
            || lower == "cookie"
            || lower == "set-cookie"
            || name.trim().parse::<reqwest::header::HeaderName>().is_err()
        {
            continue;
        }
        let val = raw_val.trim();
        if val.is_empty() || !val.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            continue;
        }
        if seen_lower.insert(lower) {
            out.insert(name.trim().to_owned(), Value::String(val.to_owned()));
        }
    }
    out
}

/// Build Grow's native Solaris v0.20.0 `BindingFallbackPolicy::Custom`.
///
/// Resolves candidate models strictly against `ctx.live_defaults` (and `profile.allowed_models`)
/// so the callback never emits `400 invalid-fallback-binding`, preserves compatible
/// `ctx.current_effort()` across model renames/replacements, and cleanly clears unsupported effort.
pub(super) fn build_binding_fallback_policy(config: Arc<RwLock<RuntimeConfig>>) -> BindingFallbackPolicy {
    BindingFallbackPolicy::custom(move |ctx: &BindingFallbackContext| match ctx.reason {
        BindingFallbackReason::EffortUnsupported => {
            BindingFallbackDecision::fallback().clear_effort()
        }
        BindingFallbackReason::ModelUnavailable => {
            let profile = ctx.live_defaults.profiles.get(&ctx.profile_id);
            let is_allowed = |candidate: &str| -> bool {
                if !ctx.live_defaults.models.contains_key(candidate) {
                    return false;
                }
                match profile {
                    Some(p) => p.allowed_models.iter().any(|m| m == candidate),
                    None => true,
                }
            };

            let cfg = config.read();
            let mut replacement: Option<String> = None;

            // 1. Legacy `provider--variant/slug` -> `provider/slug`
            if let Some(stale) = ctx.current_model()
                && let Some((raw_prov, raw_slug)) = stale.split_once('/')
                && !raw_prov.is_empty()
                && !raw_slug.is_empty()
            {
                if let Some((base_prov, _)) = raw_prov.split_once("--")
                    && !base_prov.is_empty()
                {
                    let candidate = format!("{base_prov}/{raw_slug}");
                    if is_allowed(&candidate) {
                        replacement = Some(candidate);
                    }
                }
                // 2. Unique `/<slug>` match across allowed `ctx.live_defaults.models`
                if replacement.is_none() {
                    let suffix = format!("/{raw_slug}");
                    let mut matches = ctx
                        .live_defaults
                        .models
                        .keys()
                        .filter(|k| k.ends_with(&suffix) && is_allowed(k));
                    if let Some(first) = matches.next()
                        && matches.next().is_none()
                    {
                        replacement = Some(first.clone());
                    }
                }
            }

            // 3. For child conversations: `cfg.subagent_model` preference hint
            if replacement.is_none()
                && ctx.conversation_id != "main"
                && let Some(ref sub_m) = cfg.subagent_model
                && is_allowed(sub_m)
            {
                replacement = Some(sub_m.clone());
            }

            // 4. `cfg.default_model` -> `profile.default_model` -> first allowed model
            if replacement.is_none()
                && let Some(ref def_m) = cfg.default_model
                && is_allowed(def_m)
            {
                replacement = Some(def_m.clone());
            }
            if replacement.is_none()
                && let Some(p) = profile
                && is_allowed(&p.default_model)
            {
                replacement = Some(p.default_model.clone());
            }
            if replacement.is_none() {
                replacement = ctx
                    .live_defaults
                    .models
                    .keys()
                    .find(|k| is_allowed(k))
                    .cloned();
            }
            drop(cfg);

            let Some(target_model) = replacement else {
                return BindingFallbackDecision::reject();
            };

            let decision = BindingFallbackDecision::fallback().with_model(target_model.clone());
            if let Some(cur_eff) = ctx.current_effort()
                && ctx
                    .live_defaults
                    .models
                    .get(&target_model)
                    .is_some_and(|cap| cap.reasoning_efforts.iter().any(|e| e == cur_eff))
            {
                decision.with_effort(cur_eff)
            } else {
                decision.clear_effort()
            }
        }
    })
}

pub(super) const GROW_WATCH_MAX_QUEUE_ITEMS: usize = 4096;
pub(super) const GROW_WATCH_MAX_QUEUE_BYTES: usize = 8 * 1024 * 1024;

pub(super) const VENDOR_CONTEXT_OVERFLOW_PATTERNS: [&[u8]; 10] = [
    b"context_length_exceeded",
    b"maximum context length",
    b"prompt is too long",
    b"input is too long",
    b"context window exceeded",
    b"exceeds the model's maximum context",
    b"input tokens exceed",
    b"maximum context",
    b"reduce the length of the messages",
    b"context_overflow",
];

pub(super) const VENDOR_HARD_AUTH_OR_QUOTA_PATTERNS: [&[u8]; 4] = [
    b"insufficient_quota",
    b"billing_hard_limit_reached",
    b"invalid_api_key",
    b"account_deactivated",
];

pub(super) fn is_vendor_context_overflow(err: &ModelErrorSnapshot) -> bool {
    if err.code == "context-overflow" {
        return true;
    }
    let status_eligible = matches!(err.http_status(), Some(400 | 413) | None)
        && matches!(err.code.as_str(), "invalid-request" | "model-error" | "invalid-stream");
    if !status_eligible {
        return false;
    }
    let matches_any = |text: &str| {
        let bytes = text.as_bytes();
        VENDOR_CONTEXT_OVERFLOW_PATTERNS
            .iter()
            .any(|pat| contains_ascii_case_insensitive(bytes, pat))
    };
    err.upstream_code().is_some_and(matches_any)
        || err.upstream_message().is_some_and(matches_any)
        || err
            .raw
            .as_ref()
            .and_then(|r| r.body.as_deref())
            .is_some_and(matches_any)
}

pub(super) fn is_non_recoverable_auth_or_quota_error(err: &ModelErrorSnapshot) -> bool {
    if err.code == "model-auth" || matches!(err.http_status(), Some(401 | 403)) {
        return true;
    }
    let matches_any = |text: &str| {
        let bytes = text.as_bytes();
        VENDOR_HARD_AUTH_OR_QUOTA_PATTERNS
            .iter()
            .any(|pat| contains_ascii_case_insensitive(bytes, pat))
    };
    err.upstream_code().is_some_and(matches_any)
        || err.upstream_message().is_some_and(matches_any)
}

/// Build Grow's native Solaris v1.4.0 lock-free [`ModelErrorPolicy`]:
/// 1. Captures bounded in-memory `UpstreamRawError` (`request_id`, `http_status`) onto `gate`
///    so terminal `turn_failed` and `attempt_retry` events surface upstream request trace IDs.
/// 2. Promotes recoverable vendor-specific HTTP 400/413 context-length errors on `turn` sampling
///    to `ModelErrorDecision::CompactAndRetry` before any deltas have streamed.
/// 3. Fails fast (`ModelErrorDecision::Fail`) on permanent auth/quota rejections.
pub(super) fn build_model_error_policy(gate: Arc<LiveToolGateState>) -> ModelErrorPolicy {
    ModelErrorPolicy::custom(move |ctx: &ModelErrorContext| {
        if let Some(ref raw) = ctx.error.raw {
            let turn_scope = (ctx.purpose == ModelErrorPurpose::Turn)
                .then_some(ctx.turn_id.as_deref())
                .flatten();
            gate.record_model_error_diag(
                &ctx.conversation_id,
                turn_scope,
                &ctx.request_ref,
                CachedModelErrorDiag {
                    request_id: raw.request_id.clone(),
                    http_status: raw.http_status,
                },
            );
        }
        if ctx.purpose == ModelErrorPurpose::Turn
            && ctx.compaction_available
            && !ctx.overflow_compacted
            && !ctx.had_delta
            && !matches!(ctx.default_decision, DefaultModelErrorDecision::CompactAndRetry)
            && is_vendor_context_overflow(&ctx.error)
        {
            return ModelErrorDecision::CompactAndRetry;
        }
        if is_non_recoverable_auth_or_quota_error(&ctx.error) {
            return ModelErrorDecision::Fail;
        }
        ModelErrorDecision::Default
    })
}

pub(super) fn append_request_id_diagnostic(mut msg: String, diag: Option<CachedModelErrorDiag>) -> String {
    if let Some(req_id) = diag
        .and_then(|d| d.request_id)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        && !msg.contains(&req_id)
    {
        msg.push_str(&format!(" [request_id: {req_id}]"));
    }
    msg
}

/// Returns `true` if any non-closed conversation in `session` holds a missing model or an
/// unsupported non-empty reasoning effort against `live_models`.
pub(super) fn has_stale_open_binding(
    session: &Arc<Session>,
    live_models: &IndexMap<String, ResolvedModelEntry>,
) -> bool {
    session
        .conversations()
        .list()
        .unwrap_or_default()
        .into_iter()
        .any(|c| {
            if c.get("lifecycle").and_then(Value::as_str) == Some("closed") {
                return false;
            }
            let Some(model) = c
                .pointer("/activeBinding/model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
            else {
                return false;
            };
            let Some(entry) = live_models.get(model) else {
                return true;
            };
            if let Some(eff_str) = c
                .pointer("/activeBinding/effort")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|e| !e.is_empty())
            {
                return parse_reasoning_effort(eff_str)
                    .is_none_or(|parsed| !entry.reasoning_efforts.contains(&parsed));
            }
            false
        })
}

/// Infer `(Option<agent_name>, BehaviorId)` from Solaris `"main"`'s authoritative `activeBinding`.
/// Returns `None` only when `activeBinding.instructions` holds a custom raw string that does not
/// match any known preset (so callers never clobber an active dynamic mode such as Orchestrator).
pub(super) fn resolve_binding_behavior_and_agent(
    main_rec: &Value,
    primary_presets: &BTreeMap<String, String>,
) -> Option<(Option<String>, BehaviorId)> {
    let binding = main_rec.get("activeBinding")?;
    if let Some(preset) = binding.get("instructionPreset").and_then(Value::as_str)
        && let Some((agent_name, beh_str)) = preset.rsplit_once("::")
        && let Some(beh) = BehaviorId::try_from_id(beh_str)
    {
        let agent = (!agent_name.trim().is_empty()).then(|| agent_name.to_owned());
        return Some((agent, beh));
    }
    if let Some(raw_inst) = binding.get("instructions").and_then(Value::as_str) {
        for (key, rendered) in primary_presets {
            if rendered == raw_inst
                && let Some((agent_name, beh_str)) = key.rsplit_once("::")
                && let Some(beh) = BehaviorId::try_from_id(beh_str)
            {
                let agent = (!agent_name.trim().is_empty()).then(|| agent_name.to_owned());
                return Some((agent, beh));
            }
        }
        return None;
    }
    // Neither `instructionPreset` nor raw `instructions` is set: Solaris is at the un-overridden
    // root profile default (`Normal`).
    Some((None, BehaviorId::Normal))
}

/// Sync `"main"`'s authoritative live `activeBinding.{model, effort, instructionPreset}` into
/// `ActiveSessionState`, persisting updated metadata and broadcasting state events if changed.
pub(super) async fn sync_main_binding_into_state(
    state: &ActiveSessionState,
    session_event_tx: &RuntimeEventSender,
) {
    let Some(main_rec) = state
        .session
        .conversation("main")
        .ok()
        .and_then(|h| h.record().ok())
    else {
        return;
    };
    let next_model = main_rec
        .pointer("/activeBinding/model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_owned);
    let next_effort = main_rec
        .pointer("/activeBinding/effort")
        .and_then(Value::as_str)
        .and_then(parse_reasoning_effort);
    let model_or_effort_changed = match next_model.as_deref() {
        Some(m) => {
            let cur_model = state.current_model.read();
            let cur_effort = state.current_effort.read();
            *cur_model != m || *cur_effort != next_effort
        }
        None => false,
    };

    let resolved_preset = {
        let presets = state.primary_presets.read();
        resolve_binding_behavior_and_agent(&main_rec, &presets)
    };
    let next_behavior = resolved_preset.as_ref().map(|(_, b)| *b);
    let behavior_changed = next_behavior.is_some_and(|b| *state.behavior.read() != b);

    let next_agent_def = resolved_preset
        .as_ref()
        .and_then(|(agent_opt, _)| agent_opt.as_deref())
        .and_then(|name| {
            let defs = state.agent_defs.read();
            defs.iter()
                .find(|d| d.name == name || d.selector_identity() == name)
                .cloned()
        });
    let agent_changed = next_agent_def
        .as_ref()
        .is_some_and(|def| state.active_agent.read().name != def.name);

    if !model_or_effort_changed && !behavior_changed && !agent_changed {
        return;
    }

    if model_or_effort_changed
        && let Some(ref m) = next_model
    {
        *state.current_model.write() = m.clone();
        *state.current_effort.write() = next_effort;
    }
    if behavior_changed
        && let Some(b) = next_behavior
    {
        *state.behavior.write() = b;
    }
    if agent_changed
        && let Some(ref def) = next_agent_def
    {
        *state.active_agent.write() = def.clone();
    }

    let meta_snap = {
        let mut m = state.meta.write();
        if model_or_effort_changed
            && let Some(ref model) = next_model
        {
            m.model = Some(model.clone());
            m.reasoning_effort = next_effort;
        }
        if behavior_changed
            && let Some(b) = next_behavior
        {
            m.behavior = b;
        }
        if agent_changed
            && let Some(ref def) = next_agent_def
        {
            m.agent_name = Some(def.selector_identity());
        }
        m.clone()
    };
    persist_session_metadata(&state.session, &meta_snap).await;

    if model_or_effort_changed {
        let _ = session_event_tx.send(RuntimeEvent::ContextUpdated(read_context_info(
            &state.session,
        )));
    }
    if agent_changed
        && let Some(def) = next_agent_def
    {
        let _ = session_event_tx.send(RuntimeEvent::AgentChanged {
            session_id: state.session_id.clone(),
            agent_name: def.selector_identity(),
        });
    }
    if behavior_changed
        && let Some(b) = next_behavior
    {
        let _ = session_event_tx.send(RuntimeEvent::BehaviorChanged {
            session_id: state.session_id.clone(),
            behavior: b,
        });
        publish_behavior_availability(state, session_event_tx);
    }
}

pub(super) fn auth_scheme_for_protocol(protocol: ProviderProtocol) -> &'static str {
    match protocol {
        ProviderProtocol::AnthropicMessages => "x-api-key",
        ProviderProtocol::ChatCompletions | ProviderProtocol::OpenaiResponses => "bearer",
    }
}

/// Build one logical Solaris `v0.14.0` provider declaration per Grow `[provider.<id>]`,
/// using native per-model transport overrides (`type`, `auth`, `baseUrl`, `endpoint`)
/// only when a model diverges from its provider's declared defaults.
///
/// Every model keeps its canonical `<provider_id>/<slug>` key across `switch_model`,
/// `conversation_spawn`, `sideband`, `compaction`, `session_title`, and `SubagentEntry`,
/// while single-protocol providers and default-backend models emit zero override keys
/// (preserving identical `model_binding_hash` with pre-`v0.14.0` v6 sessions).
pub(super) fn build_runtime_providers(
    models: &IndexMap<String, ResolvedModelEntry>,
    provider_defaults: &IndexMap<String, (ProviderProtocol, String)>,
) -> Vec<Value> {
    let mut grouped: IndexMap<&str, Vec<&ResolvedModelEntry>> = IndexMap::new();
    for entry in models.values() {
        grouped.entry(entry.provider_id.as_str()).or_default().push(entry);
    }

    let mut out = Vec::with_capacity(grouped.len());
    for (prov_id, entries) in grouped {
        let (prov_protocol, prov_base_url) = provider_defaults
            .get(prov_id)
            .map(|(proto, url)| (*proto, url.trim().to_owned()))
            .unwrap_or_else(|| (entries[0].protocol, entries[0].base_url.trim().to_owned()));
        let primary = entries
            .iter()
            .copied()
            .find(|e| e.protocol == prov_protocol && e.base_url.trim() == prov_base_url.as_str())
            .unwrap_or(entries[0]);
        let prov_scheme = auth_scheme_for_protocol(prov_protocol);
        let prov_headers = sanitize_endpoint_headers(&primary.extra_headers);
        let primary_loopback = is_loopback_base_url(&primary.base_url);

        let mut seen_slugs = HashSet::new();
        let model_items: Vec<Value> = entries
            .iter()
            .filter_map(|m| {
                let model_slug = m
                    .key
                    .split_once('/')
                    .map(|(_, slug)| slug)
                    .unwrap_or(&m.key);
                if model_slug.is_empty() || !seen_slugs.insert(model_slug.to_owned()) {
                    return None;
                }
                let mut modalities = vec![json!("text")];
                if m.supports_images {
                    modalities.push(json!("image"));
                }
                let efforts: Vec<Value> = m
                    .reasoning_efforts
                    .iter()
                    .map(|e| json!(e.as_str()))
                    .collect();
                let mut item = json!({
                    "id": model_slug,
                    "wireModelId": m.wire_model,
                    "contextTokens": m.context_window.max(1),
                    "maxOutputTokens": m.max_output_tokens.max(1),
                    "inputModalities": modalities,
                });
                if !efforts.is_empty() {
                    item["reasoningEfforts"] = Value::Array(efforts);
                }

                // Solaris v0.14.0 per-model transport overrides (omit keys to inherit; never emit null).
                if m.protocol != prov_protocol {
                    item["type"] = json!(m.protocol.as_wire_type());
                }
                let m_scheme = auth_scheme_for_protocol(m.protocol);
                let same_credential = m.api_key == primary.api_key
                    && m.env_key == primary.env_key
                    && (m.api_key.is_some()
                        || m.env_key.is_some()
                        || is_loopback_base_url(&m.base_url) == primary_loopback);
                if m_scheme != prov_scheme || !same_credential {
                    item["auth"] = json!({
                        "scheme": m_scheme,
                        "credentialRef": m.key,
                    });
                }
                let m_url = m.base_url.trim();
                if m_url != prov_base_url.as_str() {
                    item["baseUrl"] = json!(m_url);
                }
                let m_headers = sanitize_endpoint_headers(&m.extra_headers);
                if m_headers != prov_headers {
                    item["endpoint"] = json!({ "headers": m_headers });
                }

                Some(item)
            })
            .collect();

        if model_items.is_empty() {
            continue;
        }

        let mut prov = json!({
            "id": prov_id,
            "type": prov_protocol.as_wire_type(),
            "baseUrl": prov_base_url,
            "auth": {
                "scheme": prov_scheme,
                "credentialRef": primary.key,
            },
            "models": model_items,
        });
        if !prov_headers.is_empty() {
            prov["endpoint"] = json!({ "headers": prov_headers });
        }
        out.push(prov);
    }
    out
}

pub(super) fn apply_skill_overlay(skills: &mut [SkillInfo], overlay: &SessionOverlay) {
    for skill in skills {
        let key = skill.dedup_key();
        let (eff, _) = overlay.resolve_skill(
            if overlay.skills.contains_key(&key) {
                key.as_str()
            } else {
                skill.name.as_str()
            },
            skill.enabled,
        );
        skill.enabled = eff;
    }
}

pub(super) fn resolve_profile_default_model(
    cfg: &RuntimeConfig,
    merged_models: &IndexMap<String, ResolvedModelEntry>,
) -> String {
    cfg.default_model
        .clone()
        .filter(|m| merged_models.contains_key(m))
        .or_else(|| merged_models.keys().next().cloned())
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_runtime_profiles(
    default_root_agent_name: &str,
    primary_presets: BTreeMap<String, String>,
    subagent_specs: &[SubagentProfileSpec],
    profile_default_model: &str,
    cfg: &RuntimeConfig,
    merged_models: &IndexMap<String, ResolvedModelEntry>,
    all_tools: &[String],
    read_only_tools: &[String],
    serial_tools: &[String],
    cli_tools: Option<&[String]>,
    cli_disallowed_tools: Option<&[String]>,
    output_schema: Option<Value>,
    skills_knowledge: Option<solaris_agent::KnowledgeOptions>,
    max_turns_override: Option<u32>,
    hooks: Arc<RuntimeHooks>,
    draft_queue: Arc<RwLock<DraftQueue>>,
    goal_state: Arc<RwLock<Option<GoalState>>>,
    meta: Arc<RwLock<GrowSessionMeta>>,
    gate: Arc<LiveToolGateState>,
    event_tx: RuntimeEventSender,
) -> anyhow::Result<Vec<ProfileDefinition>> {
    let initial_instructions = primary_presets
        .get(&preset_key(default_root_agent_name, BehaviorId::Normal))
        .or_else(|| primary_presets.values().next())
        .cloned()
        .unwrap_or_else(|| "You are Grow, a collaborative workspace coding agent.".to_owned());

    let default_model_key = profile_default_model.to_owned();
    let allowed_models: Vec<String> = merged_models.keys().cloned().collect();
    let subagent_default_config_key = cfg
        .subagent_model
        .clone()
        .filter(|m| merged_models.contains_key(m))
        .unwrap_or_else(|| profile_default_model.to_owned());
    let subagent_default_model = subagent_default_config_key.clone();
    let compaction_model = cfg
        .compaction_model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty() && merged_models.contains_key(*m))
        .map(str::to_owned);
    let auto_compaction_context = ContextOptions {
        compaction: Some(CompactionOptions {
            prompt: None,
            background_trigger_ratio: None,
            blocking_limit_ratio: None,
            model: compaction_model,
            // Leave `tools_mode`, `max_output_tokens`, and `effort` unset so Solaris uses
            // `SidebandToolsMode::Inherit` and its adaptive 1M compaction defaults.
            tools_mode: None,
            max_output_tokens: None,
            effort: None,
        }),
        recall: Some(cfg.recall.to_solaris_options()),
        ..ContextOptions::default()
    };

    let model_retry = cfg.model_retry.to_solaris_options();
    let stream_idle_timeout_ms = cfg.stream_idle_timeout_ms;
    // Lock `search_tools` + `<deferred_tools>` from Turn 1 whenever any MCP server is declared
    // in config (even if disk-disabled and enabled per-session via `/mcp`) so background MCP
    // readiness and `--resume` session overrides never invalidate the Prompt KV Cache or drift
    // `implementationHash` across `/mcp` toggles.
    let mcp_discovery_mode = if !cfg.mcp_servers.is_empty() {
        ToolDiscoveryMode::Always
    } else {
        ToolDiscoveryMode::Auto
    };
    let mut profiles = Vec::with_capacity(1 + subagent_specs.len());
    let mut allowed_subagent_profile_ids = Vec::with_capacity(subagent_specs.len());

    // 1. Subagent profiles synthesized from discovered Grow `AgentDefinition`s
    for spec in subagent_specs {
        let mut sub_tools = apply_cli_tool_clamps(
            effective_tools_for_agent(all_tools, read_only_tools, &spec.definition),
            cli_tools,
            cli_disallowed_tools,
        );
        // Root-only session control tools (`worktree_land`, Goal/Plan/Scheduler
        // mutations) are strictly owned by `main`; child conversations never mount them.
        sub_tools.retain(|t| !ROOT_ONLY_CONTROL_TOOLS.contains(&t.as_str()));
        let sub_serial: Vec<String> = serial_tools
            .iter()
            .filter(|t| sub_tools.contains(t))
            .cloned()
            .collect();

        let mut opts = ProfileOptions::new(
            &spec.profile_id,
            spec.instructions.clone(),
            &subagent_default_model,
        );
        opts.models.allowed = Some(allowed_models.clone());
        if let Some(agent_eff) = spec.definition.effort {
            let eff_str: &'static str = agent_eff.into();
            if let Some(parsed) = parse_reasoning_effort(eff_str)
                && merged_models
                    .get(&subagent_default_config_key)
                    .is_some_and(|m| m.reasoning_efforts.contains(&parsed))
            {
                opts.models.default_effort = Some(parsed.as_str().to_owned());
            }
        }
        opts.tools = sub_tools;
        // Enable Solaris v0.8.0 dynamic `mcp:*` tool pool only for writable subagents
        // (never read-only profiles such as `explore`) without a closed non-MCP allowlist.
        let allows_dynamic_mcp = !spec.read_only
            && (spec.definition.tools.is_empty()
                || spec.definition.tools.iter().any(|t| {
                    t == "*" || t.starts_with("mcp") || t.starts_with("MCP")
                }));
        if allows_dynamic_mcp {
            opts.tool_pool = Some(
                ToolPoolConfig::dynamic(vec!["mcp:*".to_owned()])
                    .with_discovery(mcp_discovery_mode),
            );
        }
        if !sub_serial.is_empty() {
            opts.tool_scheduling = Some(ToolSchedulingOptions {
                max_concurrent_tools: Some(8),
                serial_tools: sub_serial,
            });
        }
        opts.retention = if spec.read_only {
            RetentionPolicy::Ephemeral
        } else {
            RetentionPolicy::Persistent
        };
        if !spec.read_only {
            opts.task_board = Some(TaskBoardConfig::enabled());
        }
        if let Some(max_turns) = spec.definition.max_turns {
            opts.limits.max_turn_steps = Some(u64::from(max_turns));
        }
        opts.limits.model_retry = Some(model_retry);
        opts.limits.stream_idle_timeout_ms = stream_idle_timeout_ms;
        if spec.definition.inherit_skills && skills_knowledge.is_some() {
            opts.knowledge = skills_knowledge.clone();
        }
        opts.human_interaction = Some(HumanInteractionOptions {
            allow_ask_user: false,
            ..Default::default()
        });
        opts.context = Some(auto_compaction_context.clone());
        opts.on_before_settle = Some(build_subagent_stop_settle_policy(
            Arc::clone(&hooks),
            spec.agent_name.clone(),
        ));
        opts.max_settle_bounces = Some(3);

        let prof = define_profile(opts)
            .map_err(|e| anyhow::anyhow!("subagent profile '{}': {e}", spec.profile_id))?;
        allowed_subagent_profile_ids.push(spec.profile_id.clone());
        profiles.push(prof);
    }

    // 2. Primary root profile (`grow`) — static core tools stay in `group = "default"`,
    // while dynamic MCP server groups (`mcp:*`) attach via Solaris v0.8.0 `ToolPoolConfig::dynamic`.
    let hooks_settle = build_root_hooks_settle_policy(Arc::clone(&hooks));
    let goal_settle =
        build_root_goal_settle_policy(hooks, draft_queue, goal_state, meta, gate, event_tx);
    let mut settle_presets: BTreeMap<String, SettlePolicyFn> = BTreeMap::new();
    settle_presets.insert("hooks".to_owned(), Arc::clone(&hooks_settle));
    settle_presets.insert("goal".to_owned(), goal_settle);

    let mut root_opts = ProfileOptions::new(
        DEFAULT_ROOT_PROFILE_ID,
        initial_instructions,
        default_model_key,
    );
    root_opts.instruction_presets = primary_presets;
    root_opts.models.allowed = Some(allowed_models);
    root_opts.tools = all_tools.to_vec();
    root_opts.tool_pool = Some(
        ToolPoolConfig::dynamic(vec!["mcp:*".to_owned()]).with_discovery(mcp_discovery_mode),
    );
    root_opts.knowledge = skills_knowledge;
    if let Some(max_turns) = max_turns_override {
        root_opts.limits.max_turn_steps = Some(u64::from(max_turns));
    }
    root_opts.limits.model_retry = Some(model_retry);
    root_opts.limits.stream_idle_timeout_ms = stream_idle_timeout_ms;
    root_opts.tool_scheduling = Some(ToolSchedulingOptions {
        max_concurrent_tools: Some(8),
        serial_tools: serial_tools.to_vec(),
    });
    root_opts.task_board = Some(TaskBoardConfig::enabled());
    root_opts.on_before_settle = Some(hooks_settle);
    root_opts.settle_presets = settle_presets;
    root_opts.max_settle_bounces = Some(5);
    root_opts.delegation = Some(DelegationOptions {
        allowed_profiles: allowed_subagent_profile_ids,
        max_depth: 3,
        max_open_children: 16,
        default_retention: None,
        allow_communication: Some(true),
        allow_configure: Some(true),
        inherit_skills: InheritSkillsMode::default(),
    });
    root_opts.human_interaction = Some(HumanInteractionOptions {
        allow_ask_user: allow_ask_user_for_behavior(BehaviorId::Normal),
        ..Default::default()
    });
    root_opts.context = Some(auto_compaction_context);
    if let Some(schema) = output_schema {
        root_opts.completion = CompletionPolicy::Strict {
            output_schema: schema,
            validate: None,
        };
    }
    let root_profile =
        define_profile(root_opts).map_err(|e| anyhow::anyhow!("root profile: {e}"))?;

    profiles.insert(0, root_profile);
    Ok(profiles)
}

