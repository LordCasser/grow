//! Async effect execution over in-process `Arc<grow_runtime::RuntimeController>`.
//!
//! Takes [`Effect`] values produced by [`super::dispatch`] and spawns them as
//! async tasks on a [`JoinSet`], feeding [`TaskResult`] back into dispatch.

mod helpers;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use grow_runtime::NewSessionParams;
use grow_runtime::types::{
    SearchSessionHit, SessionInfoData, model_display_name, should_show_model_fingerprint,
};
use tokio::task::JoinSet;

use super::super::actions::{
    self, ClipboardPasteTarget, CompactRequestStatus, ControlRequestFailure, ControlRpcOutcome,
    Effect, ListScope, ProbedAttachment, QueueControlOperation, QueueControlWire,
    SessionInfoResponse, SubagentKillOutcome, TaskResult,
};
use super::super::session_title_resolve::worktree_resume_failure_message;
use crate::event_model;
use crate::unified_log as ulog;

pub(crate) use helpers::{
    EffectMeta, SessionFlags, persist_setting, prompt_status_rpc_in_flight, sanitize_user_error,
    status_rpc_capacity_available,
};
use helpers::*;

static AGENT_CATALOG_SLOT: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(1)));

async fn run_agent_catalog_discovery<T: Send + 'static>(
    slot: Arc<tokio::sync::Semaphore>,
    deadline: Duration,
    scan: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::time::timeout(deadline, async {
        let permit = slot
            .acquire_owned()
            .await
            .map_err(|error| error.to_string())?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            scan()
        })
        .await
        .map_err(|error| error.to_string())
    })
    .await
    .map_err(|_| "Agent catalog scan timed out".to_owned())
    .and_then(std::convert::identity)
}

fn discover_local_skills(
    cwd: &Path,
    cfg: &grow_runtime::RuntimeConfig,
) -> Vec<tools::implementations::skills::types::SkillInfo> {
    use tools::implementations::skills::discovery::{
        find_command_paths, find_skill_paths, parse_skill_files,
    };
    use tools::implementations::skills::types::SkillScope;

    let grow_home = config::grow_home();
    let mut files = Vec::new();
    for path in find_skill_paths(&grow_home)
        .into_iter()
        .chain(find_command_paths(&grow_home))
    {
        files.push((path, SkillScope::User));
    }
    let proj_dir = cwd.join(".grow");
    for path in find_skill_paths(&proj_dir)
        .into_iter()
        .chain(find_command_paths(&proj_dir))
    {
        files.push((path, SkillScope::Local));
    }
    let mut skills = parse_skill_files(files);
    for skill in &mut skills {
        if let Some(&enabled) = cfg.skills_toggle.get(&skill.name) {
            skill.enabled = enabled;
        }
    }
    skills
}

fn compute_local_shell_suggestions(
    text: &str,
    cursor: usize,
    cwd: &Path,
    generation: u64,
    limit: usize,
) -> crate::views::suggestion_controller::SuggestResponseParsed {
    use crate::views::suggestion_controller::{
        CompletionItemParsed, GhostSuggestionParsed, SuggestResponseParsed, SuggestionSource,
    };

    let clamped = cursor.min(text.len());
    let prefix_slice = &text[..clamped];
    let token_start = prefix_slice
        .rfind(char::is_whitespace)
        .map_or(0, |idx| idx + 1);
    let token = &prefix_slice[token_start..clamped];
    let is_first_word = prefix_slice[..token_start].trim().is_empty();
    let max_items = limit.clamp(1, 30);

    let mut completions: Vec<CompletionItemParsed> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // 1. Filesystem path completions relative to `cwd` (or explicit dir prefix).
    let (search_dir, dir_prefix, name_prefix) = match token.rfind('/') {
        Some(slash) => {
            let dp = &token[..=slash];
            let np = &token[slash + 1..];
            let dir = if dp.starts_with('/') {
                std::path::PathBuf::from(dp)
            } else {
                cwd.join(dp)
            };
            (dir, dp.to_owned(), np.to_owned())
        }
        None => (cwd.to_path_buf(), String::new(), token.to_owned()),
    };

    if let Ok(entries) = std::fs::read_dir(&search_dir) {
        let mut names: Vec<(String, bool)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                if !name_prefix.starts_with('.') && name.starts_with('.') {
                    return None;
                }
                if !name.starts_with(&name_prefix) {
                    return None;
                }
                let is_dir = e.file_type().ok().is_some_and(|ft| ft.is_dir());
                Some((name, is_dir))
            })
            .collect();
        names.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (name, is_dir) in names.into_iter().take(max_items) {
            let suffix = if is_dir { "/" } else { "" };
            let replacement = format!("{dir_prefix}{name}{suffix}");
            if seen.insert(replacement.clone()) {
                completions.push(CompletionItemParsed {
                    display: format!("{name}{suffix}"),
                    description: if is_dir {
                        "directory".to_owned()
                    } else {
                        "file".to_owned()
                    },
                    replacement,
                    source: SuggestionSource::FilePath,
                    priority: if is_dir { 20 } else { 15 },
                    replace_range: token_start..clamped,
                    truncated: false,
                });
            }
        }
    }

    // 2. PATH executable completions for the first shell token.
    if is_first_word && !token.is_empty() && !token.contains('/') && completions.len() < max_items {
        if let Some(path_var) = std::env::var_os("PATH") {
            let mut cmds = Vec::new();
            for dir in std::env::split_paths(&path_var) {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                        continue;
                    };
                    if name.starts_with(token) && seen.insert(name.clone()) {
                        cmds.push(name);
                        if cmds.len() + completions.len() >= max_items {
                            break;
                        }
                    }
                }
                if cmds.len() + completions.len() >= max_items {
                    break;
                }
            }
            cmds.sort();
            for cmd in cmds {
                completions.push(CompletionItemParsed {
                    display: cmd.clone(),
                    description: "command".to_owned(),
                    replacement: cmd,
                    source: SuggestionSource::PathExecutable,
                    priority: 30,
                    replace_range: token_start..clamped,
                    truncated: false,
                });
            }
        }
    }

    completions.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.display.cmp(&b.display)));
    completions.truncate(max_items);

    let ghost = completions.first().and_then(|first| {
        let rest = first.replacement.strip_prefix(token)?;
        (!rest.is_empty()).then(|| GhostSuggestionParsed {
            suffix: rest.to_owned(),
            source: first.source,
        })
    });

    SuggestResponseParsed {
        ghost,
        completions,
        generation,
    }
}

fn build_session_info_from_snapshot(
    snap: &grow_runtime::SessionRuntimeSnapshot,
    cfg: &grow_runtime::RuntimeConfig,
) -> SessionInfoResponse {
    let cur_model = snap.model_state.current_model_id.as_str().to_owned();
    let resolved_entry = cfg.models.get(&cur_model);
    SessionInfoResponse {
        session_id: snap.session_id.clone(),
        cwd: snap.cwd.to_string_lossy().into_owned(),
        data: SessionInfoData {
            agent_name: Some(snap.agent_name.clone()),
            model: Some(cur_model.clone()),
            model_display_name: resolved_entry.map(|e| e.display_name.clone()),
            resolved_model_id: resolved_entry.map(|e| e.wire_model.clone()),
            model_fingerprint: None,
            show_model_fingerprint: false,
            api_backend: resolved_entry.map(|e| e.protocol.as_wire_type().to_owned()),
            turns: snap.context.turn_count,
            turn_index: snap.context.turn_count,
            context: snap.context.clone(),
        },
    }
}

fn format_session_info(
    info: &SessionInfoResponse,
    title: Option<&str>,
    show_resolved_model: bool,
) -> String {
    let session_id = &info.session_id;
    let cwd = &info.cwd;
    let model = info.data.model.as_deref().unwrap_or("unknown");
    let model_display = model_display_name(
        info.data.model_display_name.as_deref(),
        model,
        info.data.resolved_model_id.as_deref(),
        show_resolved_model,
    );
    let ctx = &info.data.context;
    let used = ctx.used;
    let total = ctx.total;
    let pct = ctx.usage_pct;
    let title_line = match title {
        Some(t) => format!("  Title: {t}\n"),
        None => String::new(),
    };
    let model_hash_line = if should_show_model_fingerprint(info.data.show_model_fingerprint, model)
    {
        info.data
            .model_fingerprint
            .as_deref()
            .map(|fp| format!("\n  Model Hash: {fp}"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let backend_line = info
        .data
        .api_backend
        .as_deref()
        .map(|b| format!("\n  API Backend: {b}"))
        .unwrap_or_default();
    let sandbox_line = sandbox::profile_name()
        .map(|profile| format!("\n  Sandbox: {profile}"))
        .unwrap_or_default();
    let turn_line = format!("\n  Turn: {}", info.data.turn_index);
    let version_display = version::display_version(update::channel_label());
    format!(
        "{title_line}  Grow version: {version_display}\n  Auth method: provider BYOK\n  Session ID: {session_id}\n  Working directory: {cwd}\n  Model: {model_display}{model_hash_line}{backend_line}{sandbox_line}{turn_line}\n  Context: {used} / {total} tokens ({pct}%)"
    )
}

fn plain_prompt_content_block(
    text: String,
    skill_token_ranges: &[std::ops::Range<usize>],
) -> event_model::ContentBlock {
    let meta = if skill_token_ranges.is_empty() {
        None
    } else {
        let ranges: Vec<serde_json::Value> = skill_token_ranges
            .iter()
            .map(|r| serde_json::json!([r.start, r.end]))
            .collect();
        let mut map = event_model::Meta::new();
        map.insert(
            crate::stream::meta::user_prompt_meta::SKILL_TOKEN_RANGES.into(),
            serde_json::Value::Array(ranges),
        );
        Some(map)
    };
    event_model::ContentBlock::Text(event_model::TextContent::new(text).meta(meta))
}

#[cfg(test)]
fn trajectory_ready_url(line: &str) -> Option<&str> {
    let (_, url) = line.strip_prefix("Trajectory for ")?.rsplit_once(": ")?;
    url.starts_with("http://").then_some(url)
}

pub(crate) fn execute(
    effect: Effect,
    tasks: &mut JoinSet<TaskResult>,
    runtime: &Arc<grow_runtime::RuntimeController>,
    cwd: &Path,
    session_flags: &SessionFlags,
) -> (bool, EffectMeta) {
    let meta = EffectMeta;
    match effect {
        Effect::ResolveInteraction {
            interaction_id,
            resolution,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let error = rt
                    .resolve_interaction(&interaction_id, resolution)
                    .await
                    .err()
                    .map(|e| sanitize_user_error(&e.to_string()));
                TaskResult::InteractionResolved {
                    interaction_id,
                    error,
                }
            });
        }

        Effect::ReviewRetainedPlan {
            agent_id,
            session_id,
            binding_epoch,
            submission_id: _,
            decision_id: _,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = match rt.retained_plan_state_for(Some(session_id.0.as_ref())).await {
                    Some(plan) => Ok(match plan.approved {
                        Some(true) => "approved".to_owned(),
                        Some(false) => "rejected".to_owned(),
                        None => "pending".to_owned(),
                    }),
                    None => Err("No retained plan in active session".to_owned()),
                };
                TaskResult::RetainedPlanReviewed {
                    agent_id,
                    session_id,
                    binding_epoch,
                    result,
                }
            });
        }

        Effect::QueryPlanDecisionStatus {
            agent_id,
            session_id,
            binding_epoch,
            submission_id,
            decision_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = match rt.retained_plan_state_for(Some(session_id.0.as_ref())).await {
                    Some(plan) => {
                        let status = match plan.approved {
                            Some(true) => "approved",
                            Some(false) => "rejected",
                            None => "pending",
                        };
                        Ok(serde_json::json!({
                            "status": status,
                            "submissionId": plan.submission_id,
                            "decisionId": plan.decision_id,
                            "feedback": plan.feedback,
                        }))
                    }
                    None => Ok(serde_json::json!({ "status": "none" })),
                };
                TaskResult::PlanApprovalDecisionStatusResolved {
                    agent_id,
                    session_id,
                    binding_epoch,
                    submission_id,
                    decision_id,
                    result,
                }
            });
        }

        Effect::QueryPlanArtifact {
            agent_id,
            session_id,
            binding_epoch,
            request_id,
        } => {
            let rt = Arc::clone(runtime);
            let sid_str = session_id.0.to_string();
            tasks.spawn(async move {
                let result = match rt.retained_plan_state_for(Some(sid_str.as_str())).await {
                    Some(plan) => Ok(
                        tools::implementations::grow_build::plan_control::PlanArtifactQueryResponse {
                            session_id: sid_str,
                            submission_id: plan.submission_id,
                            retained: true,
                            artifact_revision: plan.artifact_revision,
                            artifact_hash: plan.artifact_hash,
                            plan_content: plan.plan_content,
                            completion_report: plan.completion_report,
                        },
                    ),
                    None => Err("No plan artifact recorded for this session".to_owned()),
                };
                TaskResult::PlanArtifactResolved {
                    agent_id,
                    session_id,
                    binding_epoch,
                    request_id,
                    result,
                }
            });
        }

        Effect::WriteTranscriptFile { id, request } => {
            tasks.spawn(crate::app::transcript_file_writes::execute(id, request));
        }

        Effect::WriteMinimalTranscriptSnapshot {
            generation,
            owner,
            content,
        } => {
            tasks.spawn(async move {
                let result =
                    crate::export_cmd::write_pager_transcript_background(content, true).await;
                TaskResult::MinimalTranscriptSnapshotWritten {
                    generation,
                    owner,
                    result,
                }
            });
        }

        Effect::RegisterActiveSession { session_id, .. } => {
            crate::app::signal_handler::set_current_session_id(Some(session_id));
        }

        Effect::UnregisterActiveSession { session_id } => {
            crate::app::signal_handler::clear_current_session_id(&session_id);
        }

        Effect::SuspendForExit { exit_id } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                rt.close_active_session("suspend_for_exit").await;
                TaskResult::ExitSuspensionResolved {
                    exit_id,
                    result: Ok(()),
                }
            });
        }

        Effect::Quit => {
            ulog::info("pager quit", None, None);
            return (true, meta);
        }

        Effect::ReadyInputIntent { .. } => {
            unreachable!("ready input intent is unwrapped by process_effects")
        }

        Effect::SetWorkingDir { path } => {
            if let Err(e) = std::env::set_current_dir(&path) {
                tracing::warn!(error = %e, "project picker: failed to set_current_dir");
            }
        }

        Effect::FetchProjectPickerRecents {
            agent_id,
            picker_id,
        } => {
            tasks.spawn(async move {
                let dirs = crate::project_picker::sources::collect_recent_dirs(10).await;
                TaskResult::ProjectPickerRecentsLoaded {
                    agent_id,
                    picker_id,
                    dirs,
                }
            });
        }

        Effect::FetchDashboardLocationCandidates {
            base_cwd,
            picker_id,
        } => {
            tasks.spawn(async move {
                let (dirs, worktrees) = tokio::join!(
                    crate::project_picker::sources::collect_recent_dirs(10),
                    tokio::task::spawn_blocking(crate::git_info::worktree_label_index),
                );
                TaskResult::DashboardLocationCandidatesLoaded {
                    base_cwd,
                    picker_id,
                    dirs,
                    worktrees: worktrees.unwrap_or_default(),
                }
            });
        }

        Effect::LaunchTrajectory {
            agent_id,
            session_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .start_trajectory_viewer_for(Some(session_id.0.as_ref()))
                    .await
                    .map_err(|e| sanitize_user_error(&e.to_string()));
                TaskResult::TrajectoryLaunched { agent_id, result }
            });
        }

        Effect::CreateSession {
            agent_id,
            cwd: session_cwd,
            model_id,
            preferred_session_id,
        } => {
            let rt = Arc::clone(runtime);
            let perm_mode = session_flags.permission_mode;
            let agent_override = session_flags
                .agent_override
                .as_ref()
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            tasks.spawn(async move {
                if let Some(ref sid) = preferred_session_id {
                    let session_cwd_str = session_cwd.to_string_lossy();
                    if let Err(e) = crate::app::session_startup::ensure_session_id_available(
                        sid,
                        &session_cwd_str,
                    ) {
                        return TaskResult::SessionFailed {
                            agent_id,
                            error: sanitize_user_error(&e.to_string()),
                        };
                    }
                }
                let params = NewSessionParams {
                    session_id: preferred_session_id,
                    cwd: Some(session_cwd),
                    model_override: model_id.map(|m| m.0.to_string()),
                    effort_override: None,
                    behavior: None,
                    permission_mode: Some(perm_mode),
                    output_schema: None,
                    create_worktree: false,
                    worktree_label: None,
                    agent_override,
                    cli_agents_json: None,
                    is_non_interactive: false,
                    ..Default::default()
                };
                match rt.new_session(params).await {
                    Ok(snap) => TaskResult::SessionCreated {
                        agent_id,
                        session_id: event_model::SessionId::new(snap.session_id.clone()),
                        models: Some(snap.model_state.clone()),
                        behavior: Some(snap.behavior),
                        snapshot: Some(Box::new(snap)),
                    },
                    Err(e) => TaskResult::SessionFailed {
                        agent_id,
                        error: sanitize_user_error(&e.to_string()),
                    },
                }
            });
        }

        Effect::CreateWorktreeSession {
            agent_id,
            load_session_id,
            label,
            git_ref: _,
            model_id,
            preferred_session_id,
        } => {
            let rt = Arc::clone(runtime);
            let base_cwd = cwd.to_path_buf();
            let perm_mode = session_flags.permission_mode;
            let resume_local_miss = session_flags.resume_local_miss.clone();
            let agent_override = session_flags
                .agent_override
                .as_ref()
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            tasks.spawn(async move {
                if let Some(sid) = load_session_id {
                    let local_miss = resume_local_miss.as_deref().filter(|t| *t == sid);
                    match rt
                        .fork_session(
                            Some(&sid),
                            preferred_session_id.as_deref(),
                            true,
                            label,
                        )
                        .await
                    {
                        Ok(snap) => {
                            let wt = snap
                                .worktree_path
                                .clone()
                                .unwrap_or_else(|| snap.cwd.clone());
                            let eff = snap.cwd.clone();
                            return TaskResult::WorktreeForked {
                                agent_id,
                                session_id: event_model::SessionId::new(snap.session_id),
                                worktree_path: wt,
                                session_cwd: eff,
                                code_restored: false,
                                restore_summary: None,
                            };
                        }
                        Err(e) => {
                            return TaskResult::WorktreeSessionFailed {
                                agent_id,
                                error: worktree_resume_failure_message(
                                    local_miss,
                                    &sanitize_user_error(&e.to_string()),
                                ),
                            };
                        }
                    }
                }

                let params = NewSessionParams {
                    session_id: preferred_session_id,
                    cwd: Some(base_cwd),
                    model_override: model_id.map(|m| m.0.to_string()),
                    effort_override: None,
                    behavior: None,
                    permission_mode: Some(perm_mode),
                    output_schema: None,
                    create_worktree: true,
                    worktree_label: label,
                    agent_override,
                    cli_agents_json: None,
                    is_non_interactive: false,
                    ..Default::default()
                };
                match rt.new_session(params).await {
                    Ok(snap) => {
                        let wt = snap
                            .worktree_path
                            .clone()
                            .unwrap_or_else(|| snap.cwd.clone());
                        let eff = snap.cwd.clone();
                        TaskResult::WorktreeSessionCreated {
                            agent_id,
                            session_id: event_model::SessionId::new(snap.session_id.clone()),
                            worktree_path: wt,
                            session_cwd: eff,
                            models: Some(snap.model_state.clone()),
                            behavior: Some(snap.behavior),
                            snapshot: Some(Box::new(snap)),
                        }
                    }
                    Err(e) => TaskResult::WorktreeSessionFailed {
                        agent_id,
                        error: sanitize_user_error(&format!(
                            "couldn't create worktree session: {e}"
                        )),
                    },
                }
            });
        }

        Effect::LoadSession {
            agent_id,
            session_id,
            session_cwd: _,
        } => {
            let rt = Arc::clone(runtime);
            let acp_sid = event_model::SessionId::new(session_id.clone());
            tasks.spawn(async move {
                match rt.load_session(&session_id).await {
                    Ok(snap) => TaskResult::SessionLoaded {
                        agent_id,
                        session_id: event_model::SessionId::new(snap.session_id.clone()),
                        models: Some(snap.model_state.clone()),
                        code_restored: false,
                        restore_summary: None,
                        behavior: Some(snap.behavior),
                        snapshot: Some(Box::new(snap)),
                    },
                    Err(e) => TaskResult::SessionLoadFailed {
                        agent_id,
                        session_id: acp_sid,
                        error: sanitize_user_error(&e.to_string()),
                    },
                }
            });
        }

        Effect::FocusSession { session_id } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let _ = rt.focus_session(session_id.0.as_ref()).await;
                TaskResult::CancelComplete
            });
        }

        Effect::ReadHistoryPage {
            agent_id,
            session_id,
            conversation_id,
            generation,
            request_id,
            query,
            max_bytes,
            appearance,
            cwd,
        } => {
            let rt = Arc::clone(runtime);
            let sid_clone = session_id.clone();
            let cid_clone = conversation_id.clone();
            tasks.spawn(async move {
                let result = match rt
                    .read_messages_page(sid_clone.0.as_ref(), &cid_clone, query, max_bytes)
                    .await
                {
                    Ok(page) => tokio::task::spawn_blocking(move || {
                        let turn_message_indices: Vec<u64> = page
                            .messages
                            .iter()
                            .filter(|m| m.role == "user" && !m.synthetic)
                            .map(|m| m.index)
                            .collect();
                        let message_count = page.messages.len();
                        let mut proj =
                            crate::transcript_projection::TranscriptProjection::from_messages(
                                &page.messages,
                            );
                        proj.scrollback.set_appearance((*appearance).clone());
                        if let Some(dir) = cwd {
                            proj.scrollback.set_cwd(Some(dir));
                        }
                        proj.scrollback.finish_all_running();
                        for (_, entry) in proj.scrollback.iter_entries() {
                            entry.prepare_source_line_widths();
                        }
                        Ok(Box::new(actions::ProjectedHistoryPage {
                            scrollback: proj.scrollback,
                            total_messages: page.total_messages,
                            oldest_index: page.oldest_index,
                            newest_index: page.newest_index,
                            has_older: page.has_older,
                            has_newer: page.has_newer,
                            turn_message_indices,
                            message_count,
                        }))
                    })
                    .await
                    .map_err(|e| format!("History page projection failed: {e}"))
                    .and_then(|r| r),
                    Err(e) => Err(sanitize_user_error(&e.to_string())),
                };
                TaskResult::HistoryPageLoaded {
                    agent_id,
                    session_id,
                    conversation_id,
                    generation,
                    request_id,
                    query,
                    result,
                }
            });
        }

        Effect::ReadHistoryTimeline {
            agent_id,
            session_id,
            conversation_id,
            generation,
        } => {
            let rt = Arc::clone(runtime);
            let sid_clone = session_id.clone();
            let cid_clone = conversation_id.clone();
            tasks.spawn(async move {
                let result = rt
                    .read_timeline_catalog(sid_clone.0.as_ref(), &cid_clone)
                    .await
                    .map_err(|e| sanitize_user_error(&e.to_string()));
                TaskResult::HistoryTimelineLoaded {
                    agent_id,
                    session_id,
                    conversation_id,
                    generation,
                    result,
                }
            });
        }

        Effect::ReadChildSeedHistory { request } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let read = request.clone();
                let volume_sid = read
                    .root_session_id
                    .as_deref()
                    .unwrap_or(read.child_session_id.as_str())
                    .to_owned();
                let child_cid = read.child_session_id.clone();
                // Prefer in-memory `RuntimeController::read_messages_page` (zero full-volume disk scan!).
                let result = match rt
                    .read_messages_page(
                        &volume_sid,
                        &child_cid,
                        grow_runtime::HistoryPageQuery::Latest { limit: 256 },
                        Some(grow_runtime::DEFAULT_HISTORY_PAGE_MAX_BYTES),
                    )
                    .await
                {
                    Ok(page) => {
                        let appearance = Arc::clone(&read.appearance);
                        tokio::task::spawn_blocking(move || {
                            let mut proj =
                                crate::transcript_projection::TranscriptProjection::from_messages(
                                    &page.messages,
                                );
                            proj.scrollback.set_appearance((*appearance).clone());
                            proj.scrollback.finish_all_running();
                            for (_, entry) in proj.scrollback.iter_entries() {
                                entry.prepare_source_line_widths();
                            }
                            Ok(Box::new(proj.scrollback))
                        })
                        .await
                        .map_err(|error| error.to_string())
                        .and_then(|res| res)
                    }
                    Err(_) => tokio::task::spawn_blocking(move || {
                        crate::app::subagent::read_child_seed_history(&read)
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result),
                };
                TaskResult::ChildSeedHistoryLoaded { request, result }
            });
        }

        Effect::ReadCompleteTranscript {
            agent_id,
            root_agent_id,
            root_binding_epoch,
            session_id,
            binding_epoch,
            purpose,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let read_sid = session_id.0.to_string();
                let read_purpose = purpose.clone();
                let live_messages = rt.read_all_messages(&read_sid, "main").await.ok();
                let result = tokio::task::spawn_blocking(move || {
                    let mut projection = if let Some(ref msgs) = live_messages {
                        crate::transcript_projection::TranscriptProjection::from_messages(msgs)
                    } else {
                        let grow_home = config::grow_home();
                        let mut ts = crate::transcript_projection::TranscriptSnapshot::capture_in(
                            &grow_home,
                            &read_sid,
                        )
                        .map_err(|e| e.to_string())?;
                        let session = ts.read_session(&read_sid).map_err(|e| e.to_string())?;
                        let mut proj =
                            crate::transcript_projection::TranscriptProjection::default();
                        for event in session.events {
                            proj.apply(event);
                        }
                        proj.finish_snapshot();
                        proj
                    };
                    projection.finish_snapshot();
                    if let actions::CompleteTranscriptPurpose::CopyAssistant { n, .. } =
                        &read_purpose
                    {
                        return crate::transcript_projection::assistant_message_text(
                            &projection.scrollback,
                            *n,
                        )
                        .map(actions::CompleteTranscriptOutput::AssistantMessage);
                    }
                    let blocks = (0..projection.scrollback.len())
                        .filter_map(|index| projection.scrollback.entry(index))
                        .map(|entry| &entry.block);
                    let markdown = crate::scrollback::export::render_blocks_to_markdown(blocks);
                    if markdown.is_empty() {
                        return Err("No conversation content to export".to_string());
                    }
                    match read_purpose {
                        actions::CompleteTranscriptPurpose::Export { .. } => {
                            Ok(actions::CompleteTranscriptOutput::Markdown(markdown))
                        }
                        actions::CompleteTranscriptPurpose::Pager => {
                            crate::export_cmd::write_pager_transcript(&markdown, false)
                                .map(actions::CompleteTranscriptOutput::PagerPath)
                                .map_err(|error| error.to_string())
                        }
                        actions::CompleteTranscriptPurpose::CopyAssistant { .. } => unreachable!(),
                    }
                })
                .await
                .map_err(|error| format!("Transcript read failed: {error}"))
                .and_then(|result| result);

                TaskResult::CompleteTranscriptBuilt {
                    agent_id,
                    root_agent_id,
                    root_binding_epoch,
                    session_id,
                    binding_epoch,
                    purpose,
                    result,
                }
            });
        }

        Effect::ResyncSession {
            agent_id,
            session_id,
            cwd: _,
            generation,
            timeout: _,
            permission_mode,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid_ref = session_id.0.as_ref();
                let _ = rt
                    .set_permission_mode_for(Some(sid_ref), permission_mode)
                    .await;
                let snap = match rt.snapshot_for(Some(sid_ref)).await {
                    Ok(s) => Some(s),
                    Err(_) => rt.load_session(sid_ref).await.ok(),
                };
                TaskResult::SessionResynced {
                    agent_id,
                    session_id,
                    generation,
                    models: snap.as_ref().map(|s| s.model_state.clone()),
                    behavior: snap.as_ref().map(|s| s.behavior),
                    snapshot: snap.map(Box::new),
                }
            });
        }

        Effect::FetchSessionList {
            cwd,
            query,
            seq,
            kind_filter: _,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let query_for_blocking = query.clone();
                let res = tokio::task::spawn_blocking(move || -> Result<(Vec<_>, ListScope), String> {
                    if let Some(ref q) = query_for_blocking
                        && !q.trim().is_empty()
                    {
                        let entries = rt.search_sessions(q).map_err(|e| e.to_string())?;
                        let mapped = entries
                            .iter()
                            .filter_map(session_list_entry_to_picker_entry)
                            .take(30)
                            .collect();
                        return Ok((mapped, ListScope::All));
                    }
                    let cwd_entries = rt
                        .list_sessions(Some(&cwd))
                        .map_err(|e| e.to_string())?;
                    if !cwd_entries.is_empty() {
                        let mapped = cwd_entries
                            .iter()
                            .filter_map(session_list_entry_to_picker_entry)
                            .take(30)
                            .collect();
                        return Ok((mapped, ListScope::Cwd));
                    }
                    let all_entries = rt.list_sessions(None).map_err(|e| e.to_string())?;
                    let mapped = all_entries
                        .iter()
                        .filter_map(session_list_entry_to_picker_entry)
                        .take(30)
                        .collect();
                    Ok((mapped, ListScope::All))
                })
                .await;
                match res {
                    Ok(Ok((sessions, scope))) => TaskResult::SessionListLoaded {
                        sessions,
                        scope,
                        seq,
                        query,
                    },
                    Ok(Err(e)) => TaskResult::SessionListFailed {
                        error: sanitize_user_error(&e),
                        seq,
                        query,
                    },
                    Err(e) => TaskResult::SessionListFailed {
                        error: sanitize_user_error(&e.to_string()),
                        seq,
                        query,
                    },
                }
            });
        }

        Effect::DebounceSessionSearch { query, seq } => {
            tasks.spawn(async move {
                tokio::time::sleep(Duration::from_millis(SESSION_SEARCH_DEBOUNCE_MS)).await;
                TaskResult::SessionSearchDebounceExpired { query, seq }
            });
        }

        Effect::FetchRoster => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    rt.list_sessions(None)
                        .map(|entries| entries.iter().map(session_list_entry_to_roster).collect())
                        .map_err(|e| e.to_string())
                })
                .await;
                match res {
                    Ok(Ok(sessions)) => TaskResult::RosterLoaded { sessions },
                    Ok(Err(e)) => TaskResult::RosterFailed {
                        error: sanitize_user_error(&e),
                    },
                    Err(e) => TaskResult::RosterFailed {
                        error: sanitize_user_error(&e.to_string()),
                    },
                }
            });
        }

        Effect::FetchDashboardSessions => {
            let rt = Arc::clone(runtime);
            let cwd = cwd.to_path_buf();
            tasks.spawn(async move {
                let sessions = tokio::task::spawn_blocking(move || {
                    let entries = rt
                        .list_sessions(Some(&cwd))
                        .ok()
                        .filter(|v| !v.is_empty())
                        .or_else(|| rt.list_sessions(None).ok())
                        .unwrap_or_default();
                    entries
                        .iter()
                        .filter_map(session_list_entry_to_picker_entry)
                        .take(30)
                        .map(|p| session_picker_entry_to_roster(&p))
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                TaskResult::DashboardSessionsLoaded { sessions }
            });
        }

        Effect::LoadCardDetail {
            session_id,
            cwd: _,
            generation,
        } => {
            tasks.spawn(async move {
                use crate::app::root::CardDetail;
                let sid_clone = session_id.clone();
                let detail = tokio::task::spawn_blocking(move || {
                    let grow_home = config::grow_home();
                    if let Ok(mut snap) =
                        crate::transcript_projection::TranscriptSnapshot::capture_in(
                            &grow_home,
                            &sid_clone,
                        )
                        && let Ok(sess) = snap.read_session(&sid_clone)
                    {
                        let turn_count = sess.messages.iter().filter(|m| m.role == "user").count();
                        let tool_call_count: usize =
                            sess.messages.iter().map(|m| m.tool_calls.len()).sum();
                        let first_prompt_preview = sess
                            .messages
                            .iter()
                            .find(|m| m.role == "user")
                            .and_then(|m| m.text.lines().next())
                            .unwrap_or_default()
                            .trim()
                            .to_owned();
                        return CardDetail {
                            turn_count,
                            tool_call_count,
                            first_prompt_preview,
                        };
                    }
                    CardDetail {
                        turn_count: 0,
                        tool_call_count: 0,
                        first_prompt_preview: String::new(),
                    }
                })
                .await
                .unwrap_or(CardDetail {
                    turn_count: 0,
                    tool_call_count: 0,
                    first_prompt_preview: String::new(),
                });
                TaskResult::CardDetailLoaded {
                    session_id,
                    generation,
                    detail,
                }
            });
        }

        Effect::SendPrompt {
            agent_id,
            session_id,
            text,
            prompt_id,
            skill_token_ranges,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let block = plain_prompt_content_block(text, &skill_token_ranges);
                let parts = blocks_to_content_parts(&[block]);
                match rt
                    .submit_prompt_for(Some(session_id.0.as_ref()), parts, false)
                    .await
                {
                    Ok(()) => TaskResult::InteractionResolved {
                        interaction_id: String::new(),
                        error: None,
                    },
                    Err(e) => TaskResult::PromptResponse {
                        agent_id,
                        result: Err(sanitize_user_error(&e.to_string())),
                        http_status: None,
                        prompt_id: Some(prompt_id),
                    },
                }
            });
        }

        Effect::SendPromptBlocks {
            agent_id,
            session_id,
            blocks,
            images,
            prompt_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let merged_blocks =
                    match tokio::task::spawn_blocking(move || append_prompt_images(blocks, &images))
                        .await
                    {
                        Ok(Ok(b)) => b,
                        Ok(Err(error)) => {
                            return TaskResult::PromptResponse {
                                agent_id,
                                prompt_id: Some(prompt_id),
                                http_status: None,
                                result: Err(error),
                            };
                        }
                        Err(error) => {
                            return TaskResult::PromptResponse {
                                agent_id,
                                prompt_id: Some(prompt_id),
                                http_status: None,
                                result: Err(format!("Input image loader failed: {error}")),
                            };
                        }
                    };
                let parts = blocks_to_content_parts(&merged_blocks);
                match rt
                    .submit_prompt_for(Some(session_id.0.as_ref()), parts, false)
                    .await
                {
                    Ok(()) => TaskResult::InteractionResolved {
                        interaction_id: String::new(),
                        error: None,
                    },
                    Err(e) => TaskResult::PromptResponse {
                        agent_id,
                        result: Err(sanitize_user_error(&e.to_string())),
                        http_status: None,
                        prompt_id: Some(prompt_id),
                    },
                }
            });
        }

        Effect::SendBashCommand {
            agent_id,
            session_id,
            command,
            prompt_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                match rt
                    .execute_local_bash_turn_for(Some(session_id.0.as_ref()), &command)
                    .await
                {
                    Ok(_) => TaskResult::PromptResponse {
                        agent_id,
                        result: Ok(event_model::PromptResponse::new(event_model::StopReason::EndTurn)),
                        http_status: None,
                        prompt_id: Some(prompt_id),
                    },
                    Err(e) => TaskResult::PromptResponse {
                        agent_id,
                        result: Err(sanitize_user_error(&e.to_string())),
                        http_status: None,
                        prompt_id: Some(prompt_id),
                    },
                }
            });
        }

        Effect::CancelTurn {
            session_id,
            cancel_subagents,
            pause_goal,
            trigger: _,
            rewind_if_pristine: _,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid = Some(session_id.0.as_ref());
                if pause_goal
                    && let Ok(snap) = rt.snapshot_for(sid).await
                    && let Some(mut goal) = snap.goal
                {
                    goal.pause("User cancelled turn");
                    let _ = rt.set_goal_for(sid, Some(goal)).await;
                }
                let _ = rt.cancel_turn_for(sid, cancel_subagents).await;
                TaskResult::CancelComplete
            });
        }

        Effect::TogglePlanMode { session_id } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid = Some(session_id.0.as_ref());
                if let Ok(snap) = rt.snapshot_for(sid).await {
                    let next = if snap.behavior == grow_runtime::BehaviorId::Plan {
                        grow_runtime::BehaviorId::Normal
                    } else {
                        grow_runtime::BehaviorId::Plan
                    };
                    let _ = rt.switch_behavior_for(sid, next).await;
                }
                TaskResult::CancelComplete
            });
        }

        Effect::QueueRemove {
            agent_id,
            session_id,
            binding_epoch,
            id,
            expected_version,
            edit_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .queue_remove_for(Some(session_id.0.as_ref()), &id, Some(expected_version))
                    .await
                    .map(|()| QueueControlWire {
                        applied: true,
                        version: Some(expected_version.saturating_add(1)),
                        reason: None,
                    })
                    .map_err(|e| sanitize_user_error(&e.to_string()));
                TaskResult::QueueControlResolved {
                    agent_id,
                    session_id,
                    binding_epoch,
                    operation: QueueControlOperation::Remove,
                    id,
                    expected_version,
                    edit_id,
                    result,
                }
            });
        }

        Effect::QueueReorder {
            session_id,
            ordered_ids,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let _ = rt
                    .queue_reorder_for(Some(session_id.0.as_ref()), &ordered_ids)
                    .await;
                TaskResult::CancelComplete
            });
        }

        Effect::QueueClear { session_id } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let _ = rt.queue_clear_for(Some(session_id.0.as_ref())).await;
                TaskResult::CancelComplete
            });
        }

        Effect::QueueEdit {
            agent_id,
            session_id,
            binding_epoch,
            id,
            expected_version,
            edit_id,
            new_text,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid = Some(session_id.0.as_ref());
                let result = rt
                    .queue_edit_text_for(sid, &id, Some(expected_version), new_text)
                    .await
                    .map(|()| QueueControlWire {
                        applied: true,
                        version: Some(expected_version.saturating_add(1)),
                        reason: None,
                    })
                    .map_err(|e| sanitize_user_error(&e.to_string()));
                let _ = rt.queue_release_edit_for(sid, &id, &edit_id).await;
                TaskResult::QueueControlResolved {
                    agent_id,
                    session_id,
                    binding_epoch,
                    operation: QueueControlOperation::Save,
                    id,
                    expected_version,
                    edit_id: Some(edit_id),
                    result,
                }
            });
        }

        Effect::QueueHoldEdit {
            agent_id,
            session_id,
            id,
            expected_version,
            edit_id,
            binding_epoch,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .queue_hold_for_edit_for(Some(session_id.0.as_ref()), &id, edit_id.clone())
                    .await
                    .map(|applied| QueueControlWire {
                        applied,
                        version: Some(expected_version.saturating_add(1)),
                        reason: (!applied).then(|| "not_found".to_owned()),
                    })
                    .map_err(|e| sanitize_user_error(&e.to_string()));
                TaskResult::QueueControlResolved {
                    agent_id,
                    session_id,
                    binding_epoch,
                    operation: QueueControlOperation::Hold,
                    id,
                    expected_version,
                    edit_id: Some(edit_id),
                    result,
                }
            });
        }

        Effect::QueueReleaseEdit {
            agent_id,
            session_id,
            binding_epoch,
            id,
            expected_version,
            edit_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .queue_release_edit_for(Some(session_id.0.as_ref()), &id, &edit_id)
                    .await
                    .map(|applied| QueueControlWire {
                        applied,
                        version: Some(expected_version.saturating_add(1)),
                        reason: (!applied).then(|| "not_held".to_owned()),
                    })
                    .map_err(|e| sanitize_user_error(&e.to_string()));
                TaskResult::QueueControlResolved {
                    agent_id,
                    session_id,
                    binding_epoch,
                    operation: QueueControlOperation::Release,
                    id,
                    expected_version,
                    edit_id: Some(edit_id),
                    result,
                }
            });
        }

        Effect::QueueInterject {
            session_id,
            expected_turn_id: _,
            id,
            expected_version: _,
            new_text,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let _ = rt
                    .queue_interject_for(Some(session_id.0.as_ref()), &id, new_text)
                    .await;
                TaskResult::CancelComplete
            });
        }

        Effect::SwitchBehavior {
            agent_id,
            session_id,
            control_token,
            mode,
        } => {
            let rt = Arc::clone(runtime);
            let watermark = grow_runtime::ControlWatermark::new(
                control_token.generation,
                control_token.sequence,
                control_token.dispatch_generation,
            );
            tasks.spawn(async move {
                let result = rt
                    .switch_behavior_with_watermark(
                        Some(session_id.0.as_ref()),
                        mode,
                        Some(watermark),
                    )
                    .await
                    .map(|outcome| match outcome {
                        grow_runtime::ControlApplyOutcome::AppliedOrStaged => {
                            ControlRpcOutcome::AuthoritativeUpdatePending
                        }
                        grow_runtime::ControlApplyOutcome::Superseded => {
                            ControlRpcOutcome::Superseded
                        }
                    })
                    .map_err(|e| ControlRequestFailure {
                        session_missing: false,
                        message: sanitize_user_error(&e.to_string()),
                        terminal_published: false,
                    });
                TaskResult::SwitchBehaviorComplete {
                    agent_id,
                    session_id,
                    control_token,
                    mode,
                    result,
                }
            });
        }

        Effect::Compact {
            agent_id,
            session_id,
            user_context,
            track_foreground,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .compact_session_for(Some(session_id.0.as_ref()), user_context)
                    .await
                    .map(|()| CompactRequestStatus::Completed)
                    .map_err(|e| event_model::Error::internal_error().data(e.to_string()));
                TaskResult::CompactComplete {
                    agent_id,
                    track_foreground,
                    result,
                }
            });
        }

        Effect::FetchPromptHistory {
            agent_id,
            cwd: _,
            session_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let prompts = rt.read_prompt_history(&session_id).await.unwrap_or_default();
                TaskResult::PromptHistoryLoaded { agent_id, prompts }
            });
        }

        Effect::KillBgTask {
            session_id,
            task_id,
        } => {
            let rt = Arc::clone(runtime);
            let sid = session_id.0.to_string();
            tasks.spawn(async move {
                match rt.kill_background_task_for(Some(&sid), &task_id).await {
                    Ok(()) => TaskResult::BgTaskKilled {
                        session_id: sid,
                        task_id,
                        outcome: Some(tools::types::KillOutcome::Killed),
                    },
                    Err(e) => TaskResult::BgTaskKillFailed {
                        session_id: sid,
                        task_id,
                        error: sanitize_user_error(&e.to_string()),
                    },
                }
            });
        }

        Effect::KillSubagent {
            session_id,
            subagent_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let outcome = match rt
                    .cancel_subagent_for(Some(session_id.0.as_ref()), &subagent_id)
                    .await
                {
                    Ok(()) => SubagentKillOutcome::StoppedLive,
                    Err(_) => SubagentKillOutcome::RpcFailed,
                };
                TaskResult::KillSubagentComplete {
                    session_id,
                    subagent_id,
                    outcome,
                }
            });
        }

        Effect::SteerSubagent {
            agent_id,
            session_id,
            subagent_id,
            message,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let error = rt
                    .steer_conversation_for(Some(session_id.0.as_ref()), &subagent_id, &message)
                    .await
                    .err()
                    .map(|e| sanitize_user_error(&e.to_string()));
                TaskResult::SteerSubagentComplete {
                    agent_id,
                    subagent_id,
                    error,
                }
            });
        }

        Effect::SessionLimits {
            agent_id,
            session_id,
            patch,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let updated = patch.is_some();
                let result = match patch {
                    Some(p) => rt
                        .update_session_limits_for(Some(session_id.0.as_ref()), p)
                        .await
                        .map_err(|e| sanitize_user_error(&e.to_string())),
                    None => rt
                        .session_limits_for(Some(session_id.0.as_ref()))
                        .await
                        .map_err(|e| sanitize_user_error(&e.to_string())),
                };
                TaskResult::SessionLimitsComplete {
                    agent_id,
                    updated,
                    result,
                }
            });
        }

        Effect::DeleteScheduledTask {
            session_id,
            task_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let _ = rt
                    .delete_scheduled_task_for(Some(session_id.0.as_ref()), &task_id)
                    .await;
                TaskResult::CancelComplete
            });
        }

        Effect::SwitchModel {
            agent_id,
            session_id,
            control_token,
            model_id,
            effort,
            effort_patch: _,
        } => {
            let rt = Arc::clone(runtime);
            let watermark = grow_runtime::ControlWatermark::new(
                control_token.generation,
                control_token.sequence,
                control_token.dispatch_generation,
            );
            tasks.spawn(async move {
                let result = rt
                    .switch_model_with_watermark(
                        Some(session_id.0.as_ref()),
                        model_id.as_str(),
                        effort,
                        Some(watermark),
                    )
                    .await
                    .map(|outcome| match outcome {
                        grow_runtime::ControlApplyOutcome::AppliedOrStaged => {
                            ControlRpcOutcome::AuthoritativeUpdatePending
                        }
                        grow_runtime::ControlApplyOutcome::Superseded => {
                            ControlRpcOutcome::Superseded
                        }
                    })
                    .map_err(|e| ControlRequestFailure {
                        session_missing: false,
                        message: sanitize_user_error(&e.to_string()),
                        terminal_published: false,
                    });
                TaskResult::SwitchModelComplete {
                    agent_id,
                    session_id,
                    control_token,
                    model_id,
                    effort,
                    result,
                }
            });
        }

        Effect::SwitchAgent {
            agent_id,
            session_id,
            control_token,
            agent_name,
        } => {
            let rt = Arc::clone(runtime);
            let watermark = grow_runtime::ControlWatermark::new(
                control_token.generation,
                control_token.sequence,
                control_token.dispatch_generation,
            );
            tasks.spawn(async move {
                let result = rt
                    .switch_agent_with_watermark(
                        Some(session_id.0.as_ref()),
                        &agent_name,
                        Some(watermark),
                    )
                    .await
                    .map(|(_, outcome)| match outcome {
                        grow_runtime::ControlApplyOutcome::AppliedOrStaged => {
                            ControlRpcOutcome::AuthoritativeUpdatePending
                        }
                        grow_runtime::ControlApplyOutcome::Superseded => {
                            ControlRpcOutcome::Superseded
                        }
                    })
                    .map_err(|e| ControlRequestFailure {
                        session_missing: false,
                        message: sanitize_user_error(&e.to_string()),
                        terminal_published: false,
                    });
                TaskResult::SwitchAgentComplete {
                    agent_id,
                    session_id,
                    control_token,
                    agent_name,
                    result,
                }
            });
        }

        Effect::ProbeClipboardAttachment { ctx, change_count } => {
            tasks.spawn(async move {
                let probe_target = ctx.target.clone();
                let probe_text = ctx.source.text().map(str::to_owned);
                let probe_bracketed = ctx.source.is_bracketed();
                let probe = tokio::task::spawn_blocking(move || {
                    if change_count.is_some()
                        && crate::clipboard::clipboard_change_count_background() != change_count
                    {
                        return (ProbedAttachment::ProbeDropped, None);
                    }
                    if probe_bracketed
                        && crate::terminal::terminal_context()
                            .brand
                            .delivers_ime_as_bracketed_paste()
                    {
                        match crate::clipboard::bracketed_payload_came_from_clipboard_result(
                            probe_text.as_deref().unwrap_or(""),
                        ) {
                            Ok(true) => {}
                            Ok(false) => return (ProbedAttachment::ProbeDropped, None),
                            Err(_) => return (ProbedAttachment::ProbeFailed, None),
                        }
                    }
                    let (image_data, file_urls) =
                        match crate::clipboard::system_clipboard_probe_attachments(
                            probe_text.as_deref(),
                        ) {
                            Ok(probe) => probe,
                            Err(_) => return (ProbedAttachment::ProbeFailed, None),
                        };
                    let image = match image_data {
                        Some(data) => {
                            let mut pasted = crate::prompt_images::from_clipboard_data(&data);
                            pasted.prepare_preview_blocking();
                            match &probe_target {
                                ClipboardPasteTarget::AgentPrompt {
                                    images_dir: Some(dir),
                                    ..
                                } => {
                                    match crate::prompt_images::persist_to_session(&mut pasted, dir)
                                    {
                                        Ok(()) => ProbedAttachment::Image(pasted),
                                        Err(e) => ProbedAttachment::PersistFailed(e.to_string()),
                                    }
                                }
                                ClipboardPasteTarget::AgentPrompt {
                                    images_dir: None, ..
                                }
                                | ClipboardPasteTarget::DashboardDispatch => {
                                    ProbedAttachment::Image(pasted)
                                }
                            }
                        }
                        None => ProbedAttachment::NoRaster,
                    };
                    (image, file_urls)
                });
                let (image, file_urls) = match tokio::time::timeout(
                    Duration::from_secs(CLIPBOARD_PROBE_TIMEOUT_SECS),
                    probe,
                )
                .await
                {
                    Ok(Ok(pair)) => pair,
                    Ok(Err(_)) | Err(_) => (ProbedAttachment::ProbeFailed, None),
                };
                TaskResult::ClipboardAttachmentProbed {
                    ctx,
                    image,
                    file_urls,
                }
            });
        }

        Effect::PreparePromptImagePreview { preparation } => {
            tasks.spawn(async move {
                let preview = preparation.preview();
                if tokio::task::spawn_blocking(move || preparation.run())
                    .await
                    .is_err()
                {
                    preview.mark_failed();
                }
                TaskResult::PromptImagePreviewPrepared
            });
        }

        Effect::LoadImageViewer {
            agent_id,
            child_session_id,
            owner_id,
            source,
            protocol,
        } => {
            tasks.spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    crate::prompt_images::load_image_data(source, protocol)
                })
                .await
                .unwrap_or(crate::prompt_images::ImageLoadResult::Failed);
                TaskResult::ImageViewerLoaded {
                    agent_id,
                    child_session_id,
                    owner_id,
                    result,
                }
            });
        }

        Effect::PrepareDoctor {
            target,
            input,
            permit,
            terminal,
            request,
        } => {
            let report_only = matches!(request, crate::slash::command::DoctorRequest::Report);
            tasks.spawn(async move {
                let result = crate::app::doctor::execute(permit, move || {
                    let report = input.collect(&terminal);
                    match request {
                        crate::slash::command::DoctorRequest::ListFixes => {
                            Ok(actions::DoctorPlanningOutcome::Listing(
                                crate::diagnostics::format_applicable_automatic_fixes(
                                    &report, &terminal,
                                ),
                            ))
                        }
                        crate::slash::command::DoctorRequest::Fix(id, config_path) => {
                            match crate::diagnostics::select_fix_plan(
                                id,
                                config_path,
                                &report,
                                &terminal,
                            ) {
                                Ok(Some(plan)) => {
                                    Ok(actions::DoctorPlanningOutcome::Plan(Box::new(plan)))
                                }
                                Ok(None) => Ok(actions::DoctorPlanningOutcome::RunLocally(
                                    crate::diagnostics::human_fix_command(id)
                                        .unwrap_or_else(|| id.to_string()),
                                )),
                                Err(error) => Err(error.to_string()),
                            }
                        }
                        crate::slash::command::DoctorRequest::Report => Ok(
                            actions::DoctorPlanningOutcome::Report(
                                crate::diagnostics::format_doctor(&report),
                            ),
                        ),
                    }
                })
                .await;
                TaskResult::DoctorFixPlanned {
                    report_only,
                    target,
                    result,
                }
            });
        }

        Effect::ApplyDoctorFix { target, plan } => {
            tasks.spawn(async move {
                let result =
                    tokio::task::spawn_blocking(move || crate::diagnostics::apply_fix(*plan))
                        .await
                        .map_err(|error| format!("Could not apply the fix: {error}"))
                        .and_then(|result| result.map_err(|error| error.to_string()));
                TaskResult::DoctorFixApplied { target, result }
            });
        }

        Effect::PersistProjectPickerDisabled { disabled } => {
            persist_hint(
                tasks,
                "project_picker_disabled",
                disabled,
                "project picker opt-out",
            );
        }

        Effect::PersistDashboard(persisted) => {
            tasks.spawn(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(e) = crate::views::dashboard::state::write_persisted(&persisted) {
                        tracing::warn!(error = %e, "failed to persist dashboard config");
                    }
                })
                .await;
                TaskResult::CancelComplete
            });
        }

        Effect::PersistWorktreeMode { mode, config_key } => {
            persist_hint(tasks, config_key, mode.as_config_str(), "worktree mode");
        }

        Effect::PersistPreferredModel {
            model_id,
            reasoning_effort: _,
        } => {
            let model_str = model_id.0.to_string();
            tasks.spawn(async move {
                let result = grow_runtime::ui_settings::persist_models_default(&model_str).await;
                TaskResult::PreferredModelPersisted { result }
            });
        }

        Effect::NotifySessionPermissionMode {
            canonical,
            session_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                if let Some(mode) = grow_runtime::PermissionMode::from_canonical(canonical) {
                    let _ = rt
                        .set_permission_mode_for(Some(session_id.0.as_ref()), mode)
                        .await;
                }
                TaskResult::CancelComplete
            });
        }

        Effect::PersistSetting {
            key,
            value,
            rollback_value,
        } => {
            tasks.spawn(async move {
                match persist_setting(key, value.clone()).await {
                    Ok(()) => TaskResult::SettingPersisted { key, value },
                    Err(error) => TaskResult::SettingPersistFailed {
                        key,
                        rollback_value,
                        error,
                    },
                }
            });
        }

        Effect::FetchMcpsList {
            agent_id,
            session_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let resp = rt
                    .list_mcp_servers_info_for(Some(session_id.0.as_ref()))
                    .await;
                let servers = crate::views::mcps_modal::convert_runtime_list_response(resp);
                TaskResult::McpsListLoaded {
                    agent_id,
                    result: Ok(servers),
                }
            });
        }

        Effect::McpSetupSubmit {
            agent_id,
            session_id: _,
            server_name,
            values,
        } => {
            let rt = Arc::clone(runtime);
            let sync_cwd = cwd.to_path_buf();
            tasks.spawn(async move {
                let result = match grow_runtime::config::save_mcp_server_env_in(
                    &server_name,
                    &values,
                    &sync_cwd,
                )
                .await
                {
                    Ok(_) => {
                        let _ = rt.refresh_mcp_and_config().await;
                        Ok(())
                    }
                    Err(e) => Err(sanitize_user_error(&format!(
                        "couldn't save MCP setup values: {e}"
                    ))),
                };
                TaskResult::McpSetupSubmitDone {
                    agent_id,
                    server_name,
                    result,
                }
            });
        }

        Effect::FetchHooksList {
            agent_id,
            session_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let resp = rt.list_hooks_for(Some(session_id.0.as_ref())).await;
                TaskResult::HooksListLoaded {
                    agent_id,
                    result: Ok(resp),
                }
            });
        }

        Effect::HooksAction {
            agent_id,
            session_id,
            action,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let outcome = rt
                    .apply_hooks_action_with_scope_for(
                        Some(session_id.0.as_ref()),
                        action,
                        grow_runtime::OverrideScopeKind::GlobalDisk,
                    )
                    .await;
                TaskResult::HooksActionResult {
                    agent_id,
                    result: Ok(outcome),
                }
            });
        }

        Effect::HooksActionScoped {
            agent_id,
            session_id,
            action,
            scope,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let outcome = rt
                    .apply_hooks_action_with_scope_for(Some(session_id.0.as_ref()), action, scope)
                    .await;
                TaskResult::HooksActionResult {
                    agent_id,
                    result: Ok(outcome),
                }
            });
        }

        Effect::ResetHookOverride {
            agent_id,
            session_id,
            hook_name,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let outcome = rt
                    .reset_hook_override_for(Some(session_id.0.as_ref()), &hook_name)
                    .await;
                TaskResult::HooksActionResult {
                    agent_id,
                    result: Ok(outcome),
                }
            });
        }

        Effect::FetchSkillsList {
            agent_id,
            session_id,
            binding_epoch,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let (skills, _overrides) = rt
                    .list_skills_with_overrides_for(Some(session_id.0.as_ref()))
                    .await;
                TaskResult::SkillsListLoaded {
                    agent_id,
                    session_id,
                    binding_epoch,
                    result: Ok(skills),
                }
            });
        }

        Effect::ToggleSkill {
            agent_id,
            session_id,
            binding_epoch,
            skill_name,
            enabled,
            scope,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .set_skill_enabled_for(Some(session_id.0.as_ref()), &skill_name, enabled, scope)
                    .await
                    .map_err(|e| {
                        sanitize_user_error(&format!("couldn't toggle skill '{skill_name}': {e}"))
                    });
                TaskResult::SkillsToggleDone {
                    agent_id,
                    session_id,
                    binding_epoch,
                    result,
                }
            });
        }

        Effect::ResetSkillOverride {
            agent_id,
            session_id,
            binding_epoch,
            skill_name,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .reset_skill_override_for(Some(session_id.0.as_ref()), &skill_name)
                    .await
                    .map_err(|e| {
                        sanitize_user_error(&format!(
                            "couldn't reset skill '{skill_name}' override: {e}"
                        ))
                    });
                TaskResult::SkillsToggleDone {
                    agent_id,
                    session_id,
                    binding_epoch,
                    result,
                }
            });
        }

        Effect::UpsertMcpServer {
            agent_id,
            session_id: _,
            name,
            config,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .upsert_mcp_server(&name, &config)
                    .await
                    .map_err(|e| sanitize_user_error(&format!("couldn't save server config: {e}")));
                TaskResult::McpToggleDone { agent_id, result }
            });
        }

        Effect::DeleteMcpServer {
            agent_id,
            session_id: _,
            server_name,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .delete_mcp_server(&server_name)
                    .await
                    .map_err(|e| sanitize_user_error(&format!("couldn't delete server: {e}")));
                TaskResult::McpToggleDone { agent_id, result }
            });
        }

        Effect::ToggleMcpServer {
            agent_id,
            session_id,
            server_name,
            enabled,
            scope,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .set_mcp_server_enabled_for(
                        Some(session_id.0.as_ref()),
                        &server_name,
                        enabled,
                        scope,
                    )
                    .await
                    .map(|_| ())
                    .map_err(|e| sanitize_user_error(&e.to_string()));
                TaskResult::McpToggleDone { agent_id, result }
            });
        }

        Effect::ResetMcpServerOverride {
            agent_id,
            session_id,
            server_name,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .reset_mcp_server_override_for(Some(session_id.0.as_ref()), &server_name)
                    .await
                    .map(|_| ())
                    .map_err(|e| sanitize_user_error(&e.to_string()));
                TaskResult::McpToggleDone { agent_id, result }
            });
        }

        Effect::ToggleMcpTool {
            agent_id,
            session_id,
            server_name,
            tool_name,
            enabled,
            scope,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .set_mcp_tool_enabled_for(
                        Some(session_id.0.as_ref()),
                        &server_name,
                        &tool_name,
                        enabled,
                        scope,
                    )
                    .await
                    .map(|_| ())
                    .map_err(|e| {
                        sanitize_user_error(&format!(
                            "couldn't toggle MCP tool '{tool_name}': {e}"
                        ))
                    });
                TaskResult::McpToggleDone { agent_id, result }
            });
        }

        Effect::ResetMcpToolOverride {
            agent_id,
            session_id,
            server_name,
            tool_name,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .reset_mcp_tool_override_for(
                        Some(session_id.0.as_ref()),
                        &server_name,
                        &tool_name,
                    )
                    .await
                    .map(|_| ())
                    .map_err(|e| {
                        sanitize_user_error(&format!(
                            "couldn't reset MCP tool '{tool_name}' override: {e}"
                        ))
                    });
                TaskResult::McpToggleDone { agent_id, result }
            });
        }

        Effect::FetchSessionAgentName {
            agent_id,
            session_id,
            revision,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let agent_name = rt
                    .snapshot_for(Some(session_id.0.as_ref()))
                    .await
                    .ok()
                    .map(|s| s.agent_name);
                TaskResult::SessionAgentNameResolved {
                    agent_id,
                    session_id,
                    revision,
                    agent_name,
                }
            });
        }

        Effect::LoadAgentsModal {
            agent_id,
            cwd,
            load_token,
        } => {
            tasks.spawn(async move {
                let result = run_agent_catalog_discovery(
                    AGENT_CATALOG_SLOT.clone(),
                    Duration::from_secs(5),
                    move || crate::views::agents_modal::load_agent_catalog(&cwd),
                )
                .await;
                TaskResult::AgentsModalLoaded {
                    agent_id,
                    load_token,
                    result,
                }
            });
        }

        Effect::LoadSwitchAgentCatalog {
            agent_id,
            cwd,
            request_token,
            binding_epoch,
            session_id,
        } => {
            tasks.spawn(async move {
                let result = run_agent_catalog_discovery(
                    AGENT_CATALOG_SLOT.clone(),
                    Duration::from_secs(5),
                    move || crate::views::agents_modal::build_switch_agent_catalog(&cwd),
                )
                .await;
                TaskResult::SwitchAgentCatalogLoaded {
                    agent_id,
                    request_token,
                    binding_epoch,
                    session_id,
                    result,
                }
            });
        }

        Effect::ShowSessionInfo {
            agent_id,
            session_id,
            revision,
            show_resolved_model,
            nonce,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                match rt.snapshot_for(Some(session_id.0.as_ref())).await {
                    Ok(snap) => {
                        let cfg = rt.config_snapshot();
                        let info = build_session_info_from_snapshot(&snap, &cfg);
                        let title = (!snap.title.trim().is_empty()).then(|| snap.title.clone());
                        let text =
                            format_session_info(&info, title.as_deref(), show_resolved_model);
                        TaskResult::SessionInfoComplete {
                            agent_id,
                            session_id,
                            revision,
                            info: Box::new(info),
                            text,
                            title,
                            show_resolved_model,
                            nonce,
                        }
                    }
                    Err(e) => TaskResult::SessionInfoFailed {
                        agent_id,
                        error: sanitize_user_error(&e.to_string()),
                        nonce,
                    },
                }
            });
        }

        Effect::CloseSession {
            agent_id,
            session_id,
            binding_epoch,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                rt.close_session(session_id.0.as_ref(), "close_session")
                    .await;
                TaskResult::SessionCloseResolved {
                    agent_id,
                    session_id,
                    binding_epoch,
                    result: Ok(()),
                }
            });
        }

        Effect::RenameSession {
            agent_id,
            session_id,
            title,
            cwd: _,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid_str = session_id.0.to_string();
                match rt.rename_session(&sid_str, &title).await {
                    Ok(()) => TaskResult::RenameSessionComplete { agent_id, title },
                    Err(e) => TaskResult::RenameSessionFailed {
                        agent_id,
                        error: sanitize_user_error(&e.to_string()),
                    },
                }
            });
        }

        Effect::DeleteSession {
            session_id,
            cwd: _,
            after,
            bindings,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let was_open = rt.is_session_open(&session_id).await;
                if was_open && rt.is_session_busy(&session_id).await {
                    return TaskResult::DeleteSessionFailed {
                        session_id,
                        error: "Session is busy; wait for the active turn to finish before deleting."
                            .to_owned(),
                        runtime_invalidated: Some(false),
                        bindings,
                    };
                }
                if was_open {
                    // Close our local handle only after verifying the session is idle.
                    rt.close_session(&session_id, "delete_session").await;
                }
                match rt.delete_session(&session_id).await {
                    Ok(()) => TaskResult::DeleteSessionComplete {
                        session_id,
                        after,
                        bindings,
                    },
                    Err(e) => TaskResult::DeleteSessionFailed {
                        session_id,
                        error: sanitize_user_error(&e.to_string()),
                        runtime_invalidated: Some(was_open),
                        bindings,
                    },
                }
            });
        }

        Effect::ShowContextInfo {
            agent_id,
            session_id,
            session_binding_epoch,
            nonce,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                match rt.snapshot_for(Some(session_id.0.as_ref())).await {
                    Ok(snap) => {
                        let cfg = rt.config_snapshot();
                        let info = build_session_info_from_snapshot(&snap, &cfg);
                        TaskResult::ContextInfoComplete {
                            agent_id,
                            session_id,
                            session_binding_epoch,
                            info: Box::new(info),
                            nonce,
                        }
                    }
                    Err(e) => TaskResult::ContextInfoFailed {
                        agent_id,
                        session_id,
                        session_binding_epoch,
                        error: sanitize_user_error(&e.to_string()),
                        nonce,
                    },
                }
            });
        }

        Effect::FetchSessionUsage {
            agent_id,
            session_id,
            nonce,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                match rt.session_usage_for(Some(session_id.0.as_ref())).await {
                    Ok(resp) => TaskResult::SessionUsageComplete {
                        agent_id,
                        session_id,
                        response: Box::new(resp),
                        nonce,
                    },
                    Err(e) => TaskResult::SessionUsageFailed {
                        agent_id,
                        session_id,
                        error: sanitize_user_error(&e.to_string()),
                        nonce,
                    },
                }
            });
        }

        Effect::SendBtw {
            agent_id,
            session_id,
            question,
            minimal_request_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .ask_btw_for(Some(session_id.0.as_ref()), &question)
                    .await
                    .map_err(|e| sanitize_user_error(&format!("side question failed: {e}")));
                TaskResult::BtwResponse {
                    agent_id,
                    result,
                    minimal_request_id,
                }
            });
        }

        Effect::SendRecap {
            session_id,
            auto,
            away_period_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let result = rt
                    .session_recap_with_options(Some(session_id.0.as_ref()), auto)
                    .await
                    .map_err(|e| sanitize_user_error(&format!("recap failed: {e}")));
                TaskResult::RecapComplete {
                    session_id,
                    auto,
                    away_period_id,
                    result,
                }
            });
        }

        Effect::SendInterject {
            agent_id,
            session_id,
            expected_turn_id,
            text,
            interjection_id,
            blocks,
            images,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let seed_blocks = blocks
                    .clone()
                    .unwrap_or_else(|| vec![event_model::ContentBlock::Text(event_model::TextContent::new(text.clone()))]);
                let imgs_clone = images.clone();
                let merged = if imgs_clone.is_empty() {
                    Ok(seed_blocks)
                } else {
                    match tokio::task::spawn_blocking(move || {
                        append_prompt_images(seed_blocks, &imgs_clone)
                    })
                    .await
                    {
                        Ok(res) => res,
                        Err(e) => Err(format!("Input image loader failed: {e}")),
                    }
                };
                let merged_blocks = match merged {
                    Ok(b) => b,
                    Err(error) => {
                        return TaskResult::InterjectFailed {
                            agent_id,
                            error,
                            expected_turn_id,
                            interjection_id,
                            text,
                            blocks,
                            images,
                        };
                    }
                };
                let parts = blocks_to_content_parts(&merged_blocks);
                match rt
                    .submit_prompt_for(Some(session_id.0.as_ref()), parts, true)
                    .await
                {
                    Ok(()) => TaskResult::InterjectQueued { agent_id },
                    Err(e) => TaskResult::InterjectFailed {
                        agent_id,
                        error: sanitize_user_error(&format!("couldn't send interjection: {e}")),
                        expected_turn_id,
                        interjection_id,
                        text,
                        blocks,
                        images,
                    },
                }
            });
        }

        Effect::ExecuteSlashCommand {
            agent_id,
            session_id,
            request,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid = Some(session_id.0.as_ref());
                let raw = request.command.trim();
                let body = raw.strip_prefix('/').unwrap_or(raw);
                let (cmd, rest) = match body.split_once(char::is_whitespace) {
                    Some((c, r)) => (c, r.trim()),
                    None => (body, ""),
                };
                let outcome: Result<String, event_model::Error> = match cmd.to_ascii_lowercase().as_str() {
                    "goal" => rt
                        .execute_goal_slash_for(sid, rest)
                        .await
                        .map_err(|e| event_model::Error::invalid_params().data(e.to_string())),
                    _ => Err(event_model::Error::method_not_found()
                        .data(format!("Unsupported host slash command: /{cmd}"))),
                };
                let (receipt, error) = match outcome {
                    Ok(msg) => (Some(msg).filter(|s| !s.trim().is_empty()), None),
                    Err(err) => (None, Some(err)),
                };
                TaskResult::SlashCommandExecuted {
                    agent_id,
                    session_id,
                    request,
                    receipt,
                    error,
                }
            });
        }

        Effect::QueryPromptStatus {
            agent_id,
            session_id,
            binding_epoch,
            query_generation,
            prompt_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let status = match rt
                    .query_prompt_status_for(Some(session_id.0.as_ref()), prompt_id.as_deref())
                    .await
                {
                    Some(grow_runtime::PromptStatusSnapshot::Running { turn_start_ms }) => {
                        Ok(actions::PromptStatusWire::Running { turn_start_ms })
                    }
                    Some(grow_runtime::PromptStatusSnapshot::Queued { position }) => {
                        Ok(actions::PromptStatusWire::Queued {
                            position,
                            queue_version: 0,
                        })
                    }
                    Some(grow_runtime::PromptStatusSnapshot::Terminal {
                        stop_reason,
                        agent_result,
                    }) => Ok(actions::PromptStatusWire::Terminal {
                        stop_reason,
                        agent_result,
                    }),
                    Some(grow_runtime::PromptStatusSnapshot::Absent) => {
                        Ok(actions::PromptStatusWire::Absent)
                    }
                    None => Ok(actions::PromptStatusWire::Unavailable {
                        reason: "session is not open in runtime".to_owned(),
                    }),
                };
                TaskResult::PromptStatusResolved {
                    agent_id,
                    session_id: session_id.clone(),
                    binding_epoch,
                    query_generation,
                    prompt_id,
                    response_session_id: Some(session_id.0.to_string()),
                    response_control_epoch: Some("in-process".to_owned()),
                    observation_source: Some("runtime".into()),
                    status,
                }
            });
        }

        Effect::FetchCatalogEntry { kind, name } => {
            tasks.spawn(async move {
                TaskResult::CatalogEntryFailed {
                    error: format!("{kind} '{name}' is not cached locally"),
                }
            });
        }

        Effect::FetchBundleStatus => {
            let rt = Arc::clone(runtime);
            let scan_cwd = cwd.to_path_buf();
            tasks.spawn(async move {
                let cfg = rt.config_snapshot();
                let skills: Vec<String> = tokio::task::spawn_blocking(move || {
                    discover_local_skills(&scan_cwd, &cfg)
                        .into_iter()
                        .map(|s| s.name)
                        .collect()
                })
                .await
                .unwrap_or_default();
                let agents: Vec<String> = rt
                    .list_agents()
                    .await
                    .into_iter()
                    .map(|a| a.name)
                    .collect();
                TaskResult::BundleStatusReady {
                    has_cache: true,
                    version: Some(version::VERSION.to_owned()),
                    agents,
                    skills,
                }
            });
        }

        Effect::RefreshAvailableCommands {
            agent_id,
            session_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid = Some(session_id.0.as_ref());
                let (skills, _overrides) = rt.list_skills_with_overrides_for(sid).await;
                let mut commands = Vec::new();
                for skill in &skills {
                    if skill.enabled && skill.user_invocable {
                        commands.push(crate::app::runtime_handler::skill_to_available_command(
                            skill,
                        ));
                    }
                }
                let tools = rt.active_session_tools_for(sid).await.ok().map(|entries| {
                    entries
                        .into_iter()
                        .filter(|t| {
                            matches!(
                                t.status,
                                solaris_agent::ToolStatus::Active
                                    | solaris_agent::ToolStatus::Deferred
                            )
                        })
                        .map(|t| t.name)
                        .collect()
                });
                TaskResult::AvailableCommandsRefreshed {
                    agent_id,
                    commands,
                    tools,
                }
            });
        }

        Effect::FetchRewindPoints {
            request_id,
            agent_id,
            session_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                match rt.snapshot_for(Some(session_id.0.as_ref())).await {
                    Ok(snap) => {
                        let points = snap
                            .safe_points
                            .into_iter()
                            .enumerate()
                            .map(|(idx, sp)| crate::views::rewind::RewindPointInfo {
                                prompt_index: idx,
                                created_at: sp.created_at,
                                num_file_snapshots: 1,
                                prompt_preview: (!sp.preview.is_empty()).then_some(sp.preview),
                                has_file_changes: true,
                            })
                            .collect();
                        TaskResult::RewindPointsLoaded {
                            request_id,
                            agent_id,
                            points,
                        }
                    }
                    Err(e) => TaskResult::RewindPointsFailed {
                        request_id,
                        agent_id,
                        error: sanitize_user_error(&e.to_string()),
                    },
                }
            });
        }

        Effect::RewindPreview {
            request_id,
            agent_id,
            session_id,
            target_prompt_index,
            mode,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid = Some(session_id.0.as_ref());
                let scope = match mode {
                    crate::views::rewind::RewindMode::All => grow_runtime::RewindScope::All,
                    crate::views::rewind::RewindMode::ConversationOnly => {
                        grow_runtime::RewindScope::ConversationOnly
                    }
                    crate::views::rewind::RewindMode::FilesOnly => {
                        grow_runtime::RewindScope::FilesOnly
                    }
                };
                match rt.snapshot_for(sid).await {
                    Ok(snap) => {
                        let Some(sp) = snap.safe_points.get(target_prompt_index) else {
                            return TaskResult::RewindPreviewFailed {
                                request_id,
                                agent_id,
                                error: "Selected rewind point no longer exists".to_owned(),
                            };
                        };
                        let point_id = sp.point_id.clone();
                        let prompt_text = Some(sp.preview.clone());
                        let canonical_cwd = std::fs::canonicalize(&snap.cwd).ok();
                        let clean_files: Vec<String> =
                            match rt.preview_rewind_for(sid, &point_id, scope).await {
                                Ok(files) => files
                                    .into_iter()
                                    .map(|p| {
                                        canonical_cwd
                                            .as_deref()
                                            .and_then(|base| p.strip_prefix(base).ok())
                                            .or_else(|| p.strip_prefix(&snap.cwd).ok())
                                            .unwrap_or(p.as_path())
                                            .to_string_lossy()
                                            .into_owned()
                                    })
                                    .collect(),
                                Err(e) => {
                                    return TaskResult::RewindPreviewFailed {
                                        request_id,
                                        agent_id,
                                        error: sanitize_user_error(&e.to_string()),
                                    };
                                }
                            };
                        let response = crate::views::rewind::RewindResponse {
                            success: true,
                            target_prompt_index,
                            reverted_files: Vec::new(),
                            clean_files,
                            conflicts: Vec::new(),
                            error: None,
                            mode: Some(mode.wire_value().to_owned()),
                            prompt_text,
                        };
                        TaskResult::RewindPreviewComplete {
                            request_id,
                            agent_id,
                            response,
                            target_prompt_index,
                            mode,
                        }
                    }
                    Err(e) => TaskResult::RewindPreviewFailed {
                        request_id,
                        agent_id,
                        error: sanitize_user_error(&e.to_string()),
                    },
                }
            });
        }

        Effect::RewindExecute {
            agent_id,
            session_id,
            session_binding_epoch,
            target_prompt_index,
            mode,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid = Some(session_id.0.as_ref());
                let scope = match mode {
                    crate::views::rewind::RewindMode::All => grow_runtime::RewindScope::All,
                    crate::views::rewind::RewindMode::ConversationOnly => {
                        grow_runtime::RewindScope::ConversationOnly
                    }
                    crate::views::rewind::RewindMode::FilesOnly => {
                        grow_runtime::RewindScope::FilesOnly
                    }
                };
                let snap = match rt.snapshot_for(sid).await {
                    Ok(s) => s,
                    Err(e) => {
                        return TaskResult::RewindExecuteFailed {
                            agent_id,
                            session_id,
                            session_binding_epoch,
                            error: sanitize_user_error(&e.to_string()),
                        };
                    }
                };
                let Some(sp) = snap.safe_points.get(target_prompt_index) else {
                    return TaskResult::RewindExecuteFailed {
                        agent_id,
                        session_id,
                        session_binding_epoch,
                        error: "Selected rewind point no longer exists".to_owned(),
                    };
                };
                let point_id = sp.point_id.clone();
                let preview = sp.preview.clone();
                match rt.rewind_session_with_mode_for(sid, &point_id, scope).await {
                    Ok((_rewound_snap, restored_files)) => {
                        let canonical_cwd = std::fs::canonicalize(&snap.cwd).ok();
                        let response = crate::views::rewind::RewindResponse {
                            success: true,
                            target_prompt_index,
                            reverted_files: restored_files
                                .into_iter()
                                .map(|p| {
                                    canonical_cwd
                                        .as_deref()
                                        .and_then(|base| p.strip_prefix(base).ok())
                                        .or_else(|| p.strip_prefix(&snap.cwd).ok())
                                        .unwrap_or(p.as_path())
                                        .to_string_lossy()
                                        .into_owned()
                                })
                                .collect(),
                            clean_files: Vec::new(),
                            conflicts: Vec::new(),
                            error: None,
                            mode: Some(mode.wire_value().to_owned()),
                            prompt_text: (!preview.is_empty()).then_some(preview),
                        };
                        TaskResult::RewindExecuteComplete {
                            agent_id,
                            session_id,
                            session_binding_epoch,
                            response,
                        }
                    }
                    Err(e) => TaskResult::RewindExecuteFailed {
                        agent_id,
                        session_id,
                        session_binding_epoch,
                        error: sanitize_user_error(&e.to_string()),
                    },
                }
            });
        }

        Effect::DeepSearchSessions { query, seq } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let res = tokio::task::spawn_blocking(move || rt.search_sessions(&query)).await;
                match res {
                    Ok(Ok(entries)) => {
                        let results = entries
                            .into_iter()
                            .take(20)
                            .map(|entry| {
                                let updated_at = chrono::DateTime::from_timestamp_millis(
                                    entry.meta.updated_at_ms,
                                )
                                .map(|dt| dt.to_rfc3339())
                                .unwrap_or_default();
                                SearchSessionHit {
                                    session_id: entry.meta.id.clone(),
                                    cwd: entry.meta.cwd.clone(),
                                    summary: entry.meta.display_title().to_owned(),
                                    updated_at,
                                    score: 1.0,
                                    matched_fields: vec!["content".into()],
                                    snippet: entry.meta.last_prompt.clone(),
                                }
                            })
                            .collect();
                        TaskResult::DeepSearchResults {
                            results,
                            seq,
                            error: None,
                        }
                    }
                    Ok(Err(e)) => TaskResult::DeepSearchResults {
                        results: Vec::new(),
                        seq,
                        error: Some(sanitize_user_error(&e.to_string())),
                    },
                    Err(e) => TaskResult::DeepSearchResults {
                        results: Vec::new(),
                        seq,
                        error: Some(sanitize_user_error(&e.to_string())),
                    },
                }
            });
        }

        Effect::ForkSession {
            agent_id,
            parent_session_id,
            parent_cwd,
            parent_is_worktree,
            new_session_id,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                if let Some(ref nid) = new_session_id {
                    let parent_cwd_str = parent_cwd.to_string_lossy();
                    if let Err(e) = crate::app::session_startup::ensure_session_id_available(
                        nid,
                        &parent_cwd_str,
                    ) {
                        return TaskResult::ForkSessionFailed {
                            agent_id,
                            error: sanitize_user_error(&e.to_string()),
                        };
                    }
                }
                match rt
                    .fork_session(
                        Some(parent_session_id.0.as_ref()),
                        new_session_id.as_deref(),
                        parent_is_worktree,
                        None,
                    )
                    .await
                {
                    Ok(snap) => TaskResult::ForkSessionReady {
                        agent_id,
                        new_session_id: event_model::SessionId::new(snap.session_id),
                        cwd: snap.cwd,
                    },
                    Err(e) => TaskResult::ForkSessionFailed {
                        agent_id,
                        error: sanitize_user_error(&format!("fork failed: {e}")),
                    },
                }
            });
        }

        Effect::HydrateSessionTitleFromDisk {
            agent_id,
            session_id,
            cwd: _,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let sid_str = session_id.0.to_string();
                let title = rt
                    .read_session_meta_lockfree(&sid_str)
                    .await
                    .ok()
                    .and_then(|meta| {
                        let is_manual = meta.manual_title && meta.title.is_some();
                        let display = meta
                            .title
                            .clone()
                            .or_else(|| meta.last_prompt.clone())
                            .filter(|s| !s.trim().is_empty())?;
                        Some((display, is_manual))
                    });
                TaskResult::SessionTitleFromDisk { agent_id, title }
            });
        }

        Effect::DebounceSuggestions {
            agent_id,
            generation,
        } => {
            tasks.spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                TaskResult::SuggestionDebounceExpired {
                    agent_id,
                    generation,
                }
            });
        }

        Effect::FetchShellSuggestions {
            agent_id,
            text,
            cursor,
            cwd: req_cwd,
            generation,
            limit,
            include_ai: _,
            ai_model: _,
            session_id: _,
            token_only: _,
        } => {
            let fallback_cwd = cwd.to_path_buf();
            tasks.spawn(async move {
                let search_cwd = if req_cwd.trim().is_empty() {
                    fallback_cwd
                } else {
                    std::path::PathBuf::from(&req_cwd)
                };
                let text_for_scan = text.clone();
                let response = tokio::task::spawn_blocking(move || {
                    compute_local_shell_suggestions(
                        &text_for_scan,
                        cursor,
                        &search_cwd,
                        generation,
                        limit,
                    )
                })
                .await
                .unwrap_or_else(|_| crate::views::suggestion_controller::SuggestResponseParsed {
                    ghost: None,
                    completions: Vec::new(),
                    generation,
                });
                TaskResult::ShellSuggestionsLoaded {
                    agent_id,
                    response,
                    request_text: text,
                    request_cursor: cursor,
                }
            });
        }

        Effect::FetchPromptSuggestion {
            agent_id,
            generation,
            model,
            session_id: _,
        } => {
            let rt = Arc::clone(runtime);
            tasks.spawn(async move {
                let suggestion = rt.suggest_next_prompt(model).await;
                TaskResult::PromptSuggestionLoaded {
                    agent_id,
                    suggestion,
                    generation,
                }
            });
        }
    }
    (false, meta)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod skills_binding_tests;
