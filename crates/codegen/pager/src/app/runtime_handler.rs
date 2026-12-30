//! In-process `grow_runtime::RuntimeEvent` router and snapshot hydration for `AppView`.
//!
//! Replaces the legacy out-of-process JSON-RPC `acp_handler/` layer, routing
//! strongly-typed `RuntimeEvent`s from `Arc<RuntimeController>` directly into
//! `AgentView`, `StreamUpdateTracker`, and interactive approval/question/plan overlays.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use grow_runtime::events::{
    InteractionPrompt, InteractionResolution, MonitorTaskEntry, RuntimeEvent, RuntimeEventEnvelope,
    SessionRuntimeSnapshot, SubagentEntry, ToolCallLifecycle,
};
use grow_runtime::permission::{
    ALLOW_EDITS_SESSION_OPTION_ID, BashCommandSelectedTerms, ENABLE_ALWAYS_APPROVE_LABEL,
    ENABLE_ALWAYS_APPROVE_OPTION_ID, McpScopeSelection, default_always_allow_scope,
};
use grow_runtime::types::ModelId;
use serde_json::{Value, json};

use crate::stream::meta::NotificationMeta;
use crate::stream::model_state::ModelState;
use crate::stream::tracker::{SamplingAttemptState, TurnActivity};
use crate::app::actions::Effect;
use crate::app::agent_view::AgentView;
use crate::app::agent_view::plan::PlanArtifactPreview;
use crate::app::root::{ActiveView, AppView};
use crate::app::session::{
    AgentId, AgentSession, AgentState, BgTaskState, BgTaskStatus, GoalDisplayState,
};
use crate::app::subagent::{
    SubagentInfo, finalize_cancelled_child_view, finalize_finished_child_view,
    resolve_child_parent_delivery,
};
use crate::event_model;
use crate::scrollback::block::RenderBlock;
use crate::scrollback::blocks::{IntegrationSearchToolCallBlock, SessionEvent};
use crate::scrollback::blocks::{
    NoticeBlock, NoticeCategory, NoticeTone, SubagentBlock,
};
use crate::scrollback::state::ScrollbackState;
use crate::views::permission_view::{
    McpScope, McpScopeState, PermissionFocus, PermissionRequestArgs, PermissionViewState,
};
use crate::views::plan_approval_view::{
    PlanApprovalExtRequest, PlanApprovalExtResponse, PlanApprovalOutcome, PlanApprovalViewState,
};
use crate::views::question_view::{
    AskUserQuestionMode, Question, QuestionOption, QuestionViewState,
};

static NEXT_PERMISSION_ID: AtomicUsize = AtomicUsize::new(1);
static NEXT_RESYNC_GENERATION: AtomicU64 = AtomicU64::new(1);

const INTERACTION_ID_META_KEY: &str = "grow/interactionId";

#[derive(Debug, Clone)]
pub(crate) enum SessionMatch {
    Root(AgentId),
    Subagent { root_id: AgentId },
}

impl SessionMatch {
    pub(crate) fn agent_id(&self) -> AgentId {
        match self {
            Self::Root(id) => *id,
            Self::Subagent { root_id } => *root_id,
        }
    }
}

pub(crate) fn find_session_match(
    app: &AppView,
    session_id: &event_model::SessionId,
) -> Option<SessionMatch> {
    let target = session_id.0.as_ref();
    for (&id, agent) in &app.agents {
        if agent
            .session
            .session_id
            .as_ref()
            .is_some_and(|sid| sid.0.as_ref() == target)
        {
            return Some(SessionMatch::Root(id));
        }
        if agent.subagent_views.contains_key(target)
            || agent.session.subagent_sessions.contains_key(target)
        {
            return Some(SessionMatch::Subagent { root_id: id });
        }
    }
    None
}

fn active_or_first_root_agent_id(app: &AppView) -> Option<AgentId> {
    if let ActiveView::Agent(id) = app.active_view
        && app.agents.contains_key(&id)
    {
        return Some(id);
    }
    app.agents.keys().next().copied()
}

fn find_root_agent_for_session_exact(app: &AppView, session_id: &str) -> Option<AgentId> {
    app.agents.iter().find_map(|(&id, agent)| {
        agent
            .session
            .session_id
            .as_ref()
            .is_some_and(|sid| sid.0.as_ref() == session_id)
            .then_some(id)
    })
}

/// Resolve the owning root agent for a session-scoped `RuntimeEventEnvelope`.
/// When `session_id` is `Some(sid)`, routing is strict: events for session A are NEVER
/// painted into session B's view if session A has no open view in `app.agents`.
fn resolve_target_root_agent_id(app: &AppView, session_id: Option<&str>) -> Option<AgentId> {
    if let Some(sid) = session_id {
        return find_root_agent_for_session_exact(app, sid);
    }
    active_or_first_root_agent_id(app)
}

fn find_root_agent_for_snapshot(app: &AppView, session_id: &str) -> Option<AgentId> {
    if let Some(id) = find_root_agent_for_session_exact(app, session_id) {
        return Some(id);
    }
    // Only bind into an in-flight unbound placeholder (e.g. `new_session` before `SessionCreated`),
    // never hijack a view already bound to a different session.
    app.agents
        .iter()
        .find_map(|(&id, agent)| agent.session.session_id.is_none().then_some(id))
}

pub(crate) fn settle_unfinished_image_recovery(
    scrollback: &mut ScrollbackState,
    prompt_id: Option<&str>,
    message: &str,
) {
    settle_image_recovery_matching(scrollback, message, |block| {
        prompt_id.is_none_or(|prompt| block.prompt_id.as_deref() == Some(prompt))
    });
}

pub(crate) fn settle_stale_image_recovery(
    scrollback: &mut ScrollbackState,
    preserve_prompt_id: Option<&str>,
    message: &str,
) {
    settle_image_recovery_matching(scrollback, message, |block| {
        preserve_prompt_id.is_none_or(|prompt| block.prompt_id.as_deref() != Some(prompt))
    });
    if let Some(prompt) = preserve_prompt_id {
        let ids = scrollback
            .iter_entries()
            .filter_map(|(id, entry)| {
                matches!(&entry.block, RenderBlock::ImageRecovery(block)
                if block.running && block.prompt_id.as_deref() == Some(prompt))
                .then_some(id)
            })
            .collect::<Vec<_>>();
        for id in ids {
            scrollback.set_entry_running(id, true);
        }
    }
}

fn settle_image_recovery_matching(
    scrollback: &mut ScrollbackState,
    message: &str,
    matches: impl Fn(&crate::scrollback::blocks::ImageRecoveryBlock) -> bool,
) {
    let ids = (0..scrollback.len())
        .filter_map(|index| {
            let entry = scrollback.get(index)?;
            matches!(
                &entry.block,
                RenderBlock::ImageRecovery(block) if block.running && matches(block)
            )
            .then_some(entry.id)
        })
        .collect::<Vec<_>>();
    for id in ids {
        if let Some(entry) = scrollback.get_by_id_mut(id)
            && let Some(block) = entry.block.as_image_recovery_mut()
        {
            block.message = message.to_owned();
            block.running = false;
            block.failed = true;
            entry.invalidate_cache();
        }
        scrollback.set_entry_running(id, false);
    }
}

pub(crate) fn viewer_turn_anchor(turn_start_ms: Option<u64>) -> Instant {
    let now = Instant::now();
    let Some(start_ms) = turn_start_ms else {
        return now;
    };
    let now_wall_ms = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
    let elapsed_ms = now_wall_ms.saturating_sub(start_ms);
    now.checked_sub(Duration::from_millis(elapsed_ms))
        .unwrap_or(now)
}

pub(crate) fn session_resync_effect(
    app: &mut AppView,
    agent_id: AgentId,
    timeout: Option<Duration>,
) -> Option<Effect> {
    let agent = app.agents.get_mut(&agent_id)?;
    let session_id = agent.session.session_id.clone()?;
    let generation = NEXT_RESYNC_GENERATION.fetch_add(1, Ordering::Relaxed);
    agent.begin_session_resync(generation);
    Some(Effect::ResyncSession {
        agent_id,
        session_id,
        cwd: agent.session.cwd.clone(),
        generation,
        timeout,
        permission_mode: agent.session.permission_mode,
    })
}

pub(crate) fn hydrate_behavior_projection(
    agent: &mut AgentView,
    behavior: grow_runtime::BehaviorId,
) {
    agent.session.apply_behavior_direct(behavior);
}

pub(crate) fn apply_deferred_authoritative_controls(agent: &mut AgentView) {
    let (deferred_model, deferred_agent) = agent.session.take_deferred_authoritative_controls();
    if let Some((model_id, effort)) = deferred_model {
        let parsed_effort = effort
            .as_deref()
            .and_then(grow_runtime::config::parse_reasoning_effort);
        agent
            .session
            .models
            .set_current(model_id.into(), parsed_effort);
    }
    if let Some(name) = deferred_agent {
        agent.session.apply_agent_name(Some(name));
    }
}

pub(crate) fn sync_child_control_projection(parent: &mut AgentView, child_sid: &str) {
    let Some(child) = parent.subagent_views.get(child_sid) else {
        return;
    };
    let current_model = child
        .session
        .models
        .current
        .as_ref()
        .map(|m| Arc::<str>::from(m.0.as_ref()));
    let current_effort = child.session.models.reasoning_effort;
    if let Some(info) = parent.session.subagent_sessions.get_mut(child_sid) {
        if let Some(m) = current_model {
            info.model = Some(m);
        }
        info.reasoning_effort = current_effort;
    }
}

pub(crate) fn sync_child_control_projection_by_session_id(
    app: &mut AppView,
    session_id: &event_model::SessionId,
) {
    let child_sid = session_id.0.as_ref();
    for agent in app.agents.values_mut() {
        if agent.subagent_views.contains_key(child_sid) {
            sync_child_control_projection(agent, child_sid);
            break;
        }
    }
}

pub(crate) fn finalize_killed_subagent(
    app: &mut AppView,
    session_id: &event_model::SessionId,
    subagent_id: &str,
    status: Option<&str>,
) {
    let Some(SessionMatch::Root(root_id)) = find_session_match(app, session_id) else {
        return;
    };
    let Some(root) = app.agents.get_mut(&root_id) else {
        return;
    };
    let child_key = root
        .session
        .subagent_sessions
        .iter()
        .find_map(|(k, info)| {
            (info.subagent_id.as_ref() == subagent_id || k == subagent_id).then(|| k.clone())
        });
    let Some(child_sid) = child_key else {
        return;
    };
    let elapsed = if let Some(info) = root.session.subagent_sessions.get_mut(&child_sid) {
        info.pending_kill = false;
        info.kill_requested_at = None;
        info.finished = true;
        let final_status = status.unwrap_or("cancelled");
        info.status = Some(Arc::from(final_status));
        info.activity_label = None;
        info.last_progress_at = Instant::now();
        let elapsed = info.display_elapsed();
        info.duration_ms = Some(elapsed.as_millis() as u64);
        elapsed
    } else {
        Duration::ZERO
    };
    if let Some(child_view) = root.subagent_views.get_mut(&child_sid) {
        finalize_cancelled_child_view(child_view, elapsed);
    }
}

pub(crate) fn runtime_behavior_availability(
    current: grow_runtime::BehaviorId,
) -> tools::types::BehaviorAvailability {
    use tools::types::{
        BehaviorAvailability, BehaviorAvailabilityDisposition, BehaviorAvailabilityEntry,
        BehaviorId,
    };
    let choices = [
        BehaviorId::Normal,
        BehaviorId::Orchestrator,
        BehaviorId::Plan,
        BehaviorId::Goal,
    ]
    .into_iter()
    .map(|behavior| BehaviorAvailabilityEntry {
        behavior,
        supported: true,
        disposition: BehaviorAvailabilityDisposition::Available,
        reason: None,
    })
    .collect();
    BehaviorAvailability {
        revision: 0,
        current,
        choices,
    }
}

pub(crate) fn skill_to_available_command(
    skill: &tools::implementations::skills::types::SkillInfo,
) -> event_model::AvailableCommand {
    let description = skill
        .short_description
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&skill.description)
        .to_owned();
    let mut meta = event_model::Meta::new();
    meta.insert(
        "path".into(),
        serde_json::Value::String(skill.path.clone()),
    );
    if let Ok(scope_val) = serde_json::to_value(skill.scope) {
        meta.insert("scope".into(), scope_val);
    }
    if let Some(ref plugin) = skill.plugin_name {
        meta.insert(
            "plugin_name".into(),
            serde_json::Value::String(plugin.clone()),
        );
    }
    meta.insert("grow/commandKind".into(), serde_json::json!("action"));
    meta.insert("grow/commandSource".into(), serde_json::json!("skill"));

    let mut cmd = event_model::AvailableCommand::new(skill.name.clone(), description).meta(meta);
    if let Some(hint) = skill
        .argument_hint
        .as_deref()
        .filter(|h| !h.trim().is_empty())
    {
        cmd = cmd.input(event_model::AvailableCommandInput::Unstructured(
            event_model::UnstructuredCommandInput::new(hint.to_owned()),
        ));
    }
    cmd
}

fn sync_bg_tasks(agent: &mut AgentView, entries: &[MonitorTaskEntry]) {
    let cwd_str = agent.session.cwd.to_string_lossy().into_owned();
    let mut next_map: BTreeMap<String, BgTaskState> = BTreeMap::new();
    for item in entries {
        let status = if item.running {
            BgTaskStatus::Running
        } else if item.exit_code.is_some_and(|c| c != 0) || item.signal.is_some() {
            BgTaskStatus::Failed
        } else {
            BgTaskStatus::Done
        };
        if let Some(mut existing) = agent.session.bg_tasks.remove(&item.task_id) {
            if existing.status == BgTaskStatus::Running && !item.running {
                existing.end_time = Some(SystemTime::now());
                existing.pending_kill = false;
                existing.kill_requested_at = None;
            }
            existing.status = status;
            existing.command = item.command.clone();
            existing.description = item.description.clone();
            existing.output_file = item.output_file.to_string_lossy().into_owned();
            existing.is_monitor = item.is_monitor;
            existing.exit_code = item
                .exit_code
                .or_else(|| (!item.running && item.signal.is_none()).then_some(0));
            existing.signal = item.signal.clone();
            existing.refresh_stdout_from_file();
            next_map.insert(item.task_id.clone(), existing);
        } else {
            let mut state = BgTaskState {
                task_id: item.task_id.clone(),
                tool_call_id: item.task_id.clone(),
                command: item.command.clone(),
                description: item.description.clone(),
                cwd: cwd_str.clone(),
                output_file: item.output_file.to_string_lossy().into_owned(),
                status,
                start_time: SystemTime::now(),
                end_time: (!item.running).then(SystemTime::now),
                exit_code: item
                    .exit_code
                    .or_else(|| (!item.running && item.signal.is_none()).then_some(0)),
                signal: item.signal.clone(),
                stdout: String::new(),
                stdout_line_count: 0,
                truncated: false,
                pending_kill: false,
                kill_requested_at: None,
                scrollback_entry_id: None,
                is_monitor: item.is_monitor,
                restored_from_replay: false,
            };
            state.refresh_stdout_from_file();
            next_map.insert(item.task_id.clone(), state);
        }
    }
    agent.session.bg_tasks = next_map;
}

fn ensure_child_delegated_prompt_block(
    child: &mut AgentView,
    conversation_id: &str,
    parent_id: Option<&str>,
    target_agent: Option<&str>,
    prompt: &str,
) {
    if prompt.trim().is_empty() {
        return;
    }
    let msg_id = crate::transcript_projection::delegated_prompt_message_id(conversation_id);
    let existing_id = child.scrollback.iter_entries().find_map(|(id, entry)| {
        matches!(
            &entry.block,
            RenderBlock::UserPrompt(block)
                if block.message_id.as_deref() == Some(msg_id.as_str())
                    || block.delegated_from.is_some()
        )
        .then_some(id)
    });
    if let Some(existing_id) = existing_id {
        if let Some(agent) = target_agent.map(str::trim).filter(|a| !a.is_empty())
            && let Some(entry) = child.scrollback.get_by_id_mut(existing_id)
            && let RenderBlock::UserPrompt(ref mut block) = entry.block
            && block.delegated_agent.as_deref() != Some(agent)
        {
            block.delegated_agent = Some(agent.to_owned());
            entry.invalidate_cache();
            child.scrollback.mark_height_dirty(existing_id);
        }
        return;
    }
    let source = parent_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main");
    let block = RenderBlock::UserPrompt(
        crate::scrollback::blocks::UserPromptBlock::delegated(prompt, source)
            .with_delegated_agent(target_agent.map(str::to_owned))
            .with_message_id(msg_id),
    );
    if child.scrollback.len() == 0 {
        child.scrollback.push_block(block);
    } else {
        let mut prefix = ScrollbackState::new();
        prefix.set_appearance(child.scrollback.appearance().clone());
        prefix.push_block(block);
        child.scrollback.prepend_child_seed_history(prefix);
    }
}

fn is_root_conversation(root: &AgentView, conversation_id: &str) -> bool {
    conversation_id == "main"
        || root
            .session
            .session_id
            .as_ref()
            .is_some_and(|sid| sid.0.as_ref() == conversation_id)
}

fn ensure_child_subagent(
    root: &mut AgentView,
    conversation_id: &str,
    entry_hint: Option<&SubagentEntry>,
) {
    ensure_child_subagent_inner(root, conversation_id, entry_hint, false);
}

fn hydrate_child_subagent_from_snapshot(root: &mut AgentView, entry: &SubagentEntry) {
    ensure_child_subagent_inner(root, &entry.conversation_id, Some(entry), true);
}

fn ensure_child_subagent_inner(
    root: &mut AgentView,
    conversation_id: &str,
    entry_hint: Option<&SubagentEntry>,
    authoritative_snapshot: bool,
) {
    let mut updated_scrollback_meta: Option<(
        crate::scrollback::entry::EntryId,
        String,
        String,
        Option<String>,
    )> = None;
    if !root.session.subagent_sessions.contains_key(conversation_id) {
        let info = match entry_hint {
            Some(entry) => SubagentInfo::from_runtime_entry(entry),
            None => SubagentInfo {
                subagent_id: Arc::from(conversation_id),
                child_session_id: Arc::from(conversation_id),
                parent_id: None,
                description: Arc::from(conversation_id),
                subagent_type: Arc::from("conversation"),
                model: None,
                reasoning_effort: None,
                context_source: None,
                resumed_from: None,
                capability_mode: None,
                permission_mode: None,
                effective_permission_mode: None,
                context_normalized: false,
                parent_prompt_id: None,
                started_at: Instant::now(),
                last_progress_at: Instant::now(),
                finished: false,
                status: None,
                error: None,
                duration_ms: None,
                tool_calls: None,
                turns: None,
                turn_count: None,
                tool_call_count: None,
                tokens_used: None,
                context_window_tokens: None,
                context_usage_pct: None,
                tools_used: Vec::new(),
                error_count: None,
                activity_label: None,
                active_headline: None,
                task_board_counts: crate::views::todo_pane::TodoCounts::default(),
                task_board_rev: None,
                is_background: false,
                pending_kill: false,
                kill_requested_at: None,
                scrollback_entry_id: None,
                prompt: None,
                child_cwd: None,
                worktree_path: None,
                child_updates_replayed: false,
                history_unavailable: false,
                last_finalized_turn_id: None,
            },
        };
        let block_desc = if info.description.is_empty() {
            crate::app::subagent::format_subagent_title(&info)
        } else {
            info.description.to_string()
        };
        let entry_id = root.scrollback.push_block(RenderBlock::Subagent(
            SubagentBlock::started(
                block_desc,
                conversation_id.to_owned(),
                info.subagent_type.to_string(),
                info.model.as_deref().map(str::to_owned),
            ),
        ));
        if let Some(inserted) = root
            .session
            .subagent_sessions
            .entry(conversation_id.to_owned())
            .or_insert(info)
            .scrollback_entry_id
            .replace(entry_id)
        {
            let _ = inserted;
        }
    } else if let Some(entry) = entry_hint {
        let refreshed = SubagentInfo::from_runtime_entry(entry);
        if let Some(info) = root.session.subagent_sessions.get_mut(conversation_id) {
            let mut meta_changed = false;
            if !refreshed.subagent_type.eq_ignore_ascii_case("subagent")
                && !refreshed.subagent_type.eq_ignore_ascii_case("conversation")
                && info.subagent_type != refreshed.subagent_type
            {
                info.subagent_type = refreshed.subagent_type;
                meta_changed = true;
            }
            let current_is_placeholder =
                info.description.is_empty() || info.description.as_ref() == conversation_id;
            let refreshed_is_meaningful =
                !refreshed.description.is_empty() && refreshed.description.as_ref() != conversation_id;
            if (refreshed_is_meaningful || current_is_placeholder)
                && info.description != refreshed.description
            {
                info.description = refreshed.description;
                meta_changed = true;
            }
            if let Some(model) = refreshed.model
                && info.model.as_ref() != Some(&model)
            {
                info.model = Some(model);
                meta_changed = true;
            }
            if info.reasoning_effort != refreshed.reasoning_effort {
                info.reasoning_effort = refreshed.reasoning_effort;
                meta_changed = true;
            }
            if info.prompt.is_none()
                && let Some(prompt) = refreshed.prompt
            {
                info.prompt = Some(prompt);
            }
            if let Some(parent_id) = refreshed.parent_id
                && info.parent_id.as_ref() != Some(&parent_id)
            {
                info.parent_id = Some(parent_id);
            }
            if let Some(wt) = refreshed.worktree_path {
                info.worktree_path = Some(wt.clone());
                info.child_cwd = Some(wt);
            }
            if refreshed.finished {
                if !info.finished && info.duration_ms.is_none() && info.turns.unwrap_or(0) > 0 {
                    info.duration_ms = Some(info.started_at.elapsed().as_millis() as u64);
                }
                let preserve_terminal_status = info.finished
                    && matches!(info.status.as_deref(), Some("cancelled" | "failed"))
                    && refreshed.status.as_deref() == Some("completed");
                info.finished = true;
                if !preserve_terminal_status {
                    info.status = refreshed.status;
                }
                info.activity_label = None;
            } else {
                info.finished = false;
                info.status = None;
                if info.activity_label.is_none()
                    && let Some(label) = refreshed.activity_label
                {
                    info.activity_label = Some(label);
                }
            }
            if authoritative_snapshot {
                info.active_headline = refreshed.active_headline;
                info.task_board_counts = refreshed.task_board_counts;
                info.task_board_rev = refreshed.task_board_rev;
            } else if let Some(entry_rev) = entry.task_board_rev {
                if info.task_board_rev.is_none_or(|cur| entry_rev > cur) {
                    info.active_headline = refreshed.active_headline;
                }
            } else if info.task_board_rev.is_none() && info.active_headline.is_none() {
                info.active_headline = refreshed.active_headline;
            }
            if meta_changed
                && let Some(entry_id) = info.scrollback_entry_id
            {
                let block_desc = if info.description.is_empty() {
                    crate::app::subagent::format_subagent_title(info)
                } else {
                    info.description.to_string()
                };
                updated_scrollback_meta = Some((
                    entry_id,
                    block_desc,
                    info.subagent_type.to_string(),
                    info.model.as_deref().map(str::to_owned),
                ));
            }
        }
    }
    if let Some((entry_id, desc, kind, model)) = updated_scrollback_meta {
        if let Some(entry) = root.scrollback.get_by_id_mut(entry_id)
            && let RenderBlock::Subagent(ref mut block) = entry.block
        {
            block.description = desc;
            block.subagent_type = kind;
            block.model = model;
            entry.invalidate_cache();
        }
        root.scrollback.mark_height_dirty(entry_id);
        crate::app::subagent::refresh_conversation_target_labels_in_scrollback(
            &mut root.scrollback,
            &root.session.subagent_sessions,
            Some(conversation_id),
        );
        for child_view in root.subagent_views.values_mut() {
            crate::app::subagent::refresh_conversation_target_labels_in_scrollback(
                &mut child_view.scrollback,
                &root.session.subagent_sessions,
                Some(conversation_id),
            );
        }
    }
    if !root.subagent_views.contains_key(conversation_id) {
        let child_cwd = entry_hint
            .and_then(|e| e.worktree_path.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| root.session.cwd.clone());
        let child_session = AgentSession::new(
            root.session.id,
            Some(event_model::SessionId::new(conversation_id.to_owned())),
            root.session.models.clone(),
            child_cwd,
            root.session.permission_mode,
        );
        let mut child_scrollback = ScrollbackState::new();
        child_scrollback.set_appearance(root.scrollback.appearance().clone());
        let mut child_view = AgentView::new(child_session, child_scrollback);
        child_view.mark_as_subagent_view();
        child_view.history_conversation_id = conversation_id.to_owned();
        root.insert_subagent_view(conversation_id.to_owned(), Box::new(child_view));
    }
    let root_agent_name = if root.session.effective_behavior().locks_primary_agent() {
        "orchestrator"
    } else {
        root.session.agent_name().unwrap_or("grow")
    }
    .to_owned();
    let child_agent_name = root
        .session
        .subagent_sessions
        .get(conversation_id)
        .map(|info| info.subagent_type.to_string())
        .filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("subagent")
                && !s.eq_ignore_ascii_case("conversation")
        });
    let distinct_target_agent = child_agent_name
        .as_deref()
        .filter(|child_agent| !child_agent.eq_ignore_ascii_case(&root_agent_name))
        .map(str::to_owned);
    let prompt_for_child = entry_hint
        .and_then(|e| e.initial_prompt.as_deref())
        .map(str::to_owned)
        .or_else(|| {
            root.session
                .subagent_sessions
                .get(conversation_id)
                .and_then(|info| info.prompt.as_deref().map(str::to_owned))
        });
    let parent_label = entry_hint
        .and_then(|e| e.parent_id.as_deref())
        .map(|pid| {
            crate::app::subagent::lookup_conversation_target_label(
                &root.session.subagent_sessions,
                pid,
            )
            .map(|l| crate::app::subagent::clamp_conversation_target_header(&l))
            .unwrap_or_else(|| pid.to_owned())
        });
    let model_for_child = entry_hint
        .and_then(|e| e.model.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(child_view) = root.subagent_views.get_mut(conversation_id) {
        if let Some(wt) = entry_hint.and_then(|e| e.worktree_path.as_deref()) {
            child_view.session.cwd = PathBuf::from(wt);
        }
        if let Some(ref agent_name) = child_agent_name {
            child_view.session.apply_agent_name(Some(agent_name.clone()));
        }
        if let Some(entry) = entry_hint {
            if let Some(model_str) = model_for_child {
                let model_id = ModelId::new(model_str);
                if child_view.session.models.current.as_ref() != Some(&model_id) {
                    child_view.session.models.current = Some(model_id);
                }
            }
            // Assign authoritative effort directly (never via `set_current(..., None)`, which
            // falls back to catalog meta), so `sync_child_control_projection` on child view open
            // preserves explicit `None` when effort is cleared or unset.
            child_view.session.models.reasoning_effort = entry
                .effort
                .as_deref()
                .and_then(grow_runtime::config::parse_reasoning_effort);
        }
        if let Some(ref prompt) = prompt_for_child {
            ensure_child_delegated_prompt_block(
                child_view,
                conversation_id,
                parent_label.as_deref(),
                distinct_target_agent.as_deref(),
                prompt,
            );
        }
        if let Some(entry) = entry_hint {
            if authoritative_snapshot {
                child_view.todo.hydrate_task_board(
                    entry.todos.clone(),
                    entry.task_board_rev,
                    entry.active_headline.clone(),
                );
            } else if let Some(entry_rev) = entry.task_board_rev
                && (!entry.todos.is_empty() || entry.active_headline.is_some())
                && child_view.todo.rev().is_none_or(|cur| entry_rev > cur)
            {
                child_view.todo.hydrate_task_board(
                    entry.todos.clone(),
                    Some(entry_rev),
                    entry.active_headline.clone(),
                );
                if let Some(info) = root.session.subagent_sessions.get_mut(conversation_id) {
                    info.task_board_counts =
                        crate::views::todo_pane::TodoCounts::from_items(&entry.todos);
                    info.task_board_rev = Some(entry_rev);
                }
            }
            if authoritative_snapshot
                && matches!(
                    entry.lifecycle.as_str(),
                    "idle" | "closed" | "completed" | "failed" | "cancelled" | "terminated"
                )
                && child_view.session.state.is_busy()
            {
                child_view.session.finish_turn(&mut child_view.scrollback);
                child_view.mark_turn_finished();
                child_view.scrollback.finish_all_running();
            }
        }
    }
}

/// Hydrate an [`AgentView`] directly from a [`SessionRuntimeSnapshot`].
pub(crate) fn apply_snapshot_to_agent(
    agent: &mut AgentView,
    snap: &SessionRuntimeSnapshot,
    replay_messages: bool,
) {
    let acp_sid = event_model::SessionId::new(snap.session_id.clone());
    if agent.session.session_id.as_ref() != Some(&acp_sid) {
        agent.bind_session_id(acp_sid);
    }
    agent.session.cwd = snap.cwd.clone();
    agent.session.set_worktree(snap.worktree_path.is_some());
    agent.session.tracker.set_session_cwd(&snap.cwd);

    if let Some(clean_title) = crate::views::session_title::usable_snapshot_title(snap)
        && agent.display_name.is_none()
    {
        if snap.manual_title {
            agent.display_name = Some(clean_title.clone());
        }
        agent.generated_session_title = Some(clean_title);
    }

    let available: indexmap::IndexMap<ModelId, grow_runtime::types::ModelInfo> = snap
        .model_state
        .available_models
        .iter()
        .map(|info| (info.model_id.clone(), info.clone()))
        .collect();
    agent.session.models.update_catalog(
        available,
        Some(snap.model_state.current_model_id.clone()),
    );
    agent.session.models.set_current(
        snap.model_state.current_model_id.clone(),
        snap.model_state.current_effort,
    );

    agent.session.permission_mode = snap.permission_mode;
    agent.session.apply_behavior_direct(snap.behavior);
    agent.session.resolve_in_flight_behavior(
        snap.behavior,
        crate::app::session::BehaviorControlResolution::Applied,
        None,
    );
    if agent.session.deferred_session_mode == Some(snap.behavior) {
        agent.session.deferred_session_mode = None;
    }
    if let Some(avail) = snap.behavior_availability.clone() {
        agent.session.tracker.apply_behavior_availability(avail);
    } else if agent.session.tracker.behavior_availability().is_none() {
        agent
            .session
            .tracker
            .set_behavior_availability(runtime_behavior_availability(snap.behavior));
    } else {
        agent
            .session
            .tracker
            .update_behavior_availability_current(snap.behavior);
    }
    if !snap.available_tools.is_empty() {
        agent.session.available_tools = Some(snap.available_tools.iter().cloned().collect());
    }
    agent.session.apply_agent_name(Some(snap.agent_name.clone()));

    agent.apply_full_context_info(snap.context.clone());
    agent.session.session_usage = Some(snap.usage.clone());
    agent.todo.hydrate_task_board(
        snap.todos.clone(),
        snap.task_board_rev,
        snap.active_headline.clone(),
    );

    let prev_floor = agent
        .session
        .goal_state
        .as_ref()
        .map(|g| g.live_elapsed_ms())
        .unwrap_or(0);
    agent.session.goal_state = snap
        .goal
        .as_ref()
        .map(|g| GoalDisplayState::from_runtime_goal(g, prev_floor));

    if replay_messages {
        agent
            .session
            .server_queue
            .replace_authoritative(snap.draft_queue.clone());
    } else {
        let running_pid = agent.session.current_prompt_id.clone();
        let _ = agent
            .session
            .server_queue
            .apply_server_update(snap.draft_queue.clone(), running_pid.as_deref());
    }
    agent.sync_queue_pane();
    agent
        .session
        .apply_scheduled_tasks_snapshot(&snap.scheduled_tasks);
    sync_bg_tasks(agent, &snap.background_tasks);

    for sub in &snap.subagents {
        hydrate_child_subagent_from_snapshot(agent, sub);
    }

    agent.update_history_meta(snap.history.clone());
    if replay_messages {
        agent.session.loading_replay = false;
    }
}

fn strip_grow_tool_prefix(name: &str) -> &str {
    name.strip_prefix("Grow:")
        .or_else(|| name.strip_prefix("GrowHashline:"))
        .unwrap_or(name)
}

fn infer_tool_kind(name: &str) -> event_model::ToolKind {
    let normalized = strip_grow_tool_prefix(name);
    match normalized {
        "read_file" | "hashline_read" => event_model::ToolKind::Read,
        "write_file" | "write" | "search_replace" | "edit_file" | "apply_patch"
        | "hashline_edit" => event_model::ToolKind::Edit,
        "grep" | "hashline_grep" | "glob" => event_model::ToolKind::Search,
        "bash" | "run_terminal_command" => event_model::ToolKind::Execute,
        "web_fetch" | "web_search" => event_model::ToolKind::Fetch,
        "switch_mode" => event_model::ToolKind::SwitchMode,
        _ => event_model::ToolKind::Other,
    }
}

/// Resolve a friendly target conversation label (preferring the conversation's
/// semantic title, or `main`) for Solaris cross-conversation / worktree tools so
/// sibling conversations sharing the same agent role remain clearly distinguishable.
fn resolve_tool_target_label(root: &AgentView, raw_input: Option<&Value>) -> Option<String> {
    let raw = raw_input?;
    let target_id = raw
        .get("targetId")
        .or_else(|| raw.get("conversation_id"))
        .or_else(|| raw.get("conversationId"))
        .or_else(|| raw.get("fromConversationId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let resolved = crate::app::subagent::lookup_conversation_target_label(
        &root.session.subagent_sessions,
        target_id,
    )?;
    Some(crate::app::subagent::clamp_conversation_target_header(&resolved))
}

fn format_attempt_retry_reason(code: &str, detail: Option<&str>) -> String {
    let code = code.trim();
    if code == "transport"
        && let Some(det) = detail
            .map(str::trim)
            .map(|s| s.split(" — ").next().unwrap_or(s).trim())
            .filter(|s| !s.is_empty())
    {
        let mut segs = det.split(',').map(str::trim).filter(|s| !s.is_empty());
        if let Some(first) = segs.next() {
            if let Some(second) = segs.next()
                && second.starts_with("HTTP ")
            {
                return format!("{first}, {second}");
            }
            return first.to_owned();
        }
    }
    code.to_owned()
}

fn format_turn_failed_detail(code: &str, message: &str) -> String {
    grow_runtime::format_turn_failed_detail(code, message)
}

/// Format child conversation activity text so Solaris SDK control primitives
/// and Async ReAct lifecycle states display friendly verbs instead of raw `Running: conversation_observe`.
fn format_child_tool_activity(
    tool_name: &str,
    status: ToolCallLifecycle,
    input: Option<&Value>,
) -> String {
    let normalized = strip_grow_tool_prefix(tool_name);
    let mcp_label = crate::scrollback::blocks::tool::structured::format_mcp_display_label(normalized);
    let display_name = mcp_label.as_deref().unwrap_or(normalized);
    match status {
        ToolCallLifecycle::Queued => return format!("Queued: {display_name}"),
        ToolCallLifecycle::AwaitingApproval => return format!("Waiting approval: {display_name}"),
        ToolCallLifecycle::Backgrounded => return format!("Backgrounded: {display_name}"),
        _ => {}
    }
    if let Some(label) = mcp_label {
        return format!("Calling {label}");
    }
    match normalized {
        "conversation_observe" => "Waiting on conversations".to_owned(),
        "conversation_spawn" => "Spawning conversation".to_owned(),
        "conversation_ask" => "Asking conversation".to_owned(),
        "conversation_send" => "Sending to conversation".to_owned(),
        "conversation_cancel" => "Cancelling conversation".to_owned(),
        "conversation_terminate" => "Terminating conversation".to_owned(),
        "conversation_configure" => "Configuring conversation".to_owned(),
        "conversation_delegate" => "Delegating to conversation".to_owned(),
        "task_board" => "Updating task board".to_owned(),
        "worktree_land" => "Landing worktree".to_owned(),
        "load_skill" => "Loading skill".to_owned(),
        "search_tools" | "search_tool" => {
            IntegrationSearchToolCallBlock::activity(input).to_owned()
        }
        "search_skills" => "Searching skills".to_owned(),
        "recall_context" => grow_runtime::project_recall_context(input, None).activity_label,
        "read_artifact" => "Reading artifact".to_owned(),
        "ask_user" => "Waiting for answer".to_owned(),
        "lsp" => "Running LSP".to_owned(),
        "plan_control" => "Updating plan".to_owned(),
        "create_goal" => "Creating goal".to_owned(),
        "get_goal" => "Checking goal".to_owned(),
        "monitor" => "Starting monitor".to_owned(),
        "list_active_sessions" => "Listing active sessions".to_owned(),
        other => format!("Running: {other}"),
    }
}

// Only the local prompt that owns this turn can be withdrawn. Its cancellation
// and the rewind acknowledgement arrive through different channels.
fn accept_turn_output(root: &mut AgentView, turn_id: &str) -> bool {
    if root.session.is_withdrawing_prompt() || root.is_rewound_prompt(turn_id) {
        return false;
    }
    if let Some(prompt) = &root.session.in_flight_prompt
        && prompt.prompt_id == root.session.current_prompt_id
    {
        root.session.in_flight_prompt = None;
    }
    true
}

fn retire_optimistic_echo_for_agent(app: &mut AppView, root_id: AgentId, prompt_id: &str) {
    if prompt_id.is_empty() {
        return;
    }
    if let Some(root) = app.agents.get_mut(&root_id)
        && root.session.server_queue.retire(prompt_id)
    {
        root.sync_queue_pane();
    }
}

fn resolve_durable_terminal_pid(
    root: &AgentView,
    turn_id: &str,
    prompt_id: Option<&str>,
) -> String {
    match prompt_id.filter(|s| !s.is_empty()) {
        Some(pid) => pid.to_owned(),
        None if root.session.state.is_terminal_turn()
            && root.session.active_runtime_turn_id.as_deref() == Some(turn_id) =>
        {
            root.session
                .current_prompt_id
                .clone()
                .unwrap_or_else(|| turn_id.to_owned())
        }
        None => turn_id.to_owned(),
    }
}

fn ensure_streaming_turn_active(target: &mut AgentView, turn_id: &str) {
    if target.session.state.is_idle() {
        let pid = target
            .session
            .current_prompt_id
            .clone()
            .unwrap_or_else(|| turn_id.to_owned());
        target.adopt_running_prompt(pid);
        if !turn_id.is_empty() {
            target.session.active_runtime_turn_id = Some(turn_id.to_owned());
        }
    } else if target.session.state.is_turn_submitting() {
        let pid = target
            .session
            .current_prompt_id
            .clone()
            .unwrap_or_else(|| turn_id.to_owned());
        target.session.state = AgentState::TurnRunning;
        target.session.current_prompt_id = Some(pid);
        if !turn_id.is_empty() {
            target.session.active_runtime_turn_id = Some(turn_id.to_owned());
        }
    } else if target.session.active_runtime_turn_id.is_none() && !turn_id.is_empty() {
        target.session.active_runtime_turn_id = Some(turn_id.to_owned());
    }
}

#[allow(clippy::too_many_arguments)]
fn build_tool_approval_view(
    agent: &AgentView,
    interaction_id: &str,
    conversation_id: &str,
    call_id: &str,
    tool_name: &str,
    arguments: &Value,
    reason: &str,
    diff_preview: Option<&str>,
    non_bypassable: bool,
    response_tx: tokio::sync::oneshot::Sender<Result<event_model::RequestPermissionResponse, event_model::Error>>,
) -> PermissionViewState {
    let normalized = strip_grow_tool_prefix(tool_name);
    let is_shell = matches!(
        normalized,
        "bash" | "run_terminal_command" | "run_terminal_cmd"
    );
    let is_edit = matches!(
        normalized,
        "write_file" | "write" | "search_replace" | "edit_file" | "apply_patch" | "hashline_edit"
    );
    let mcp_parts = mcp::split_qualified_mcp_tool_name(normalized);

    let mut bash_highlights = None;
    let mut bash_selection_count = 0;
    let mut bash_command_raw = None;
    let mut mcp_scope = None;
    let mut description = Vec::new();

    if is_shell {
        let cmd = arguments
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !cmd.is_empty() {
            bash_command_raw = Some(cmd.to_owned());
            let has_command_hazard =
                grow_runtime::permission::detect_command_argument_hazard(cmd).is_some();
            if !non_bypassable
                && !has_command_hazard
                && let Some(hl) = grow_runtime::bash_splitting::primary_command_from_script(cmd)
                && hl
                    .highlighted_words
                    .first()
                    .is_some_and(|w| !w.trim().is_empty())
            {
                bash_selection_count = default_always_allow_scope(&hl.highlighted_words);
                bash_highlights = Some(hl);
            }
        }
    } else if let Some((server, _action)) = mcp_parts {
        mcp_scope = Some(McpScopeState {
            tool_name: normalized.to_owned(),
            server_prefix: Some(server.to_owned()),
            selected: McpScope::Tool,
        });
        if !arguments.is_null()
            && let Ok(pretty) = serde_json::to_string_pretty(arguments)
        {
            description.extend(pretty.lines().map(str::to_owned));
        }
    } else if let Some(diff) = diff_preview {
        description.extend(diff.lines().map(str::to_owned));
    } else if !arguments.is_null()
        && let Ok(pretty) = serde_json::to_string_pretty(arguments)
    {
        description.extend(pretty.lines().map(str::to_owned));
    }

    let is_subagent = !is_root_conversation(agent, conversation_id);
    let mut options = vec![event_model::PermissionOption::new(
        "allow-once",
        if non_bypassable {
            if is_edit {
                "Yes, apply this protected edit once"
            } else {
                "Yes, allow once"
            }
        } else {
            "Yes"
        },
        event_model::PermissionOptionKind::AllowOnce,
    )];
    if !non_bypassable {
        if is_edit {
            if !is_subagent {
                options.push(event_model::PermissionOption::new(
                    ALLOW_EDITS_SESSION_OPTION_ID,
                    "Yes, allow all edits during this session",
                    event_model::PermissionOptionKind::AllowAlways,
                ));
            }
        } else if mcp_scope.is_some() {
            options.push(event_model::PermissionOption::new(
                "allow-always-mcp",
                "Yes, always allow this MCP tool",
                event_model::PermissionOptionKind::AllowAlways,
            ));
        } else if is_shell {
            if bash_highlights.is_some() {
                options.push(event_model::PermissionOption::new(
                    "allow-always",
                    "Yes, always allow matching command prefix",
                    event_model::PermissionOptionKind::AllowAlways,
                ));
            }
        } else {
            options.push(event_model::PermissionOption::new(
                "allow-always",
                format!("Yes, always allow {normalized}"),
                event_model::PermissionOptionKind::AllowAlways,
            ));
        }
        if !is_subagent {
            options.push(event_model::PermissionOption::new(
                ENABLE_ALWAYS_APPROVE_OPTION_ID,
                ENABLE_ALWAYS_APPROVE_LABEL,
                event_model::PermissionOptionKind::AllowAlways,
            ));
        }
    }
    options.push(event_model::PermissionOption::new(
        "reject-once",
        "No, and tell Grow what to do differently",
        event_model::PermissionOptionKind::RejectOnce,
    ));

    let title = if !reason.trim().is_empty() {
        format!("Allow {normalized}? ({reason})")
    } else {
        format!("Allow {normalized}?")
    };

    let subagent_label = is_subagent.then(|| {
        agent
            .session
            .subagent_sessions
            .get(conversation_id)
            .map(crate::app::subagent::format_subagent_title)
            .unwrap_or_else(|| conversation_id.to_owned())
    });

    let owner_sid = if !is_subagent {
        agent
            .session
            .session_id
            .clone()
            .unwrap_or_else(|| event_model::SessionId::new("main"))
    } else {
        event_model::SessionId::new(conversation_id.to_owned())
    };

    let mut req_meta = event_model::Meta::new();
    req_meta.insert(
        INTERACTION_ID_META_KEY.into(),
        Value::String(interaction_id.to_owned()),
    );
    let tc_update = event_model::ToolCallUpdate::new(
        call_id.to_owned(),
        event_model::ToolCallUpdateFields::new()
            .title(Some(title.clone()))
            .kind(Some(infer_tool_kind(normalized)))
            .raw_input(Some(arguments.clone())),
    );
    let req = event_model::RequestPermissionRequest::new(owner_sid, tc_update, options.clone())
        .meta(Some(req_meta));

    PermissionViewState {
        request: PermissionRequestArgs {
            request: req,
            response_tx,
        },
        id: NEXT_PERMISSION_ID.fetch_add(1, Ordering::Relaxed),
        focus: PermissionFocus::Options,
        options,
        active_idx: 0,
        bash_highlights,
        bash_selection_count,
        bash_command_raw,
        mcp_scope,
        title,
        description,
        args_expanded: false,
        desc_scroll: 0,
        subagent_label,
        options_area_height: 0,
        options_scroll_offset: 0,
    }
}

fn map_permission_response_to_resolution(
    tool_name: &str,
    resp: Result<event_model::RequestPermissionResponse, event_model::Error>,
) -> InteractionResolution {
    let normalized = strip_grow_tool_prefix(tool_name);
    let Ok(response) = resp else {
        return InteractionResolution::ToolApproval {
            approved: false,
            remember_rule: None,
            switch_mode: None,
            feedback: None,
        };
    };
    match response.outcome {
        event_model::RequestPermissionOutcome::Cancelled => InteractionResolution::ToolApproval {
            approved: false,
            remember_rule: None,
            switch_mode: None,
            feedback: None,
        },
        event_model::RequestPermissionOutcome::Selected(sel) => {
            let opt = sel.option_id.0.as_ref();
            if opt == "reject-once" || opt.starts_with("reject") {
                let feedback = response
                    .meta
                    .as_ref()
                    .and_then(|m| m.get("followup_message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                return InteractionResolution::ToolApproval {
                    approved: false,
                    remember_rule: None,
                    switch_mode: None,
                    feedback,
                };
            }
            let switch_mode = (opt == ENABLE_ALWAYS_APPROVE_OPTION_ID)
                .then_some(grow_runtime::PermissionMode::AlwaysApprove);
            let remember_rule = if opt == ALLOW_EDITS_SESSION_OPTION_ID {
                Some(ALLOW_EDITS_SESSION_OPTION_ID.to_owned())
            } else if opt == "allow-always-mcp" {
                response
                    .meta
                    .as_ref()
                    .and_then(|m| serde_json::from_value::<McpScopeSelection>(Value::Object(m.clone())).ok())
                    .map(|scope| match scope {
                        McpScopeSelection::Tool { tool_name } => tool_name,
                        McpScopeSelection::Server { server } => format!("mcp__{server}__*"),
                    })
                    .or_else(|| Some(normalized.to_owned()))
            } else if opt == "allow-always" {
                let is_shell = matches!(
                    normalized,
                    "bash" | "run_terminal_command" | "run_terminal_cmd"
                );
                if let Some(terms) = response.meta.as_ref().and_then(|m| {
                    serde_json::from_value::<BashCommandSelectedTerms>(Value::Object(m.clone())).ok()
                }) {
                    let prefix = terms.command_parts.join(" ");
                    if !prefix.trim().is_empty() {
                        Some(format!("bash({prefix}*)"))
                    } else if is_shell {
                        None
                    } else {
                        Some(normalized.to_owned())
                    }
                } else if is_shell {
                    // Never fall back to bare unrestricted shell tool allow when selected terms are absent.
                    None
                } else {
                    Some(normalized.to_owned())
                }
            } else {
                None
            };
            InteractionResolution::ToolApproval {
                approved: true,
                remember_rule,
                switch_mode,
                feedback: None,
            }
        }
    }
}

fn parse_question_item(item: &Value, fallback_prompt: &str) -> Option<Question> {
    let obj = item.as_object()?;
    let question_text = obj
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let trimmed = fallback_prompt.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })?;
    let options: Vec<QuestionOption> = obj
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|opt| {
                    if let Some(s) = opt.as_str() {
                        let label = s.trim();
                        if label.is_empty() {
                            return None;
                        }
                        Some(QuestionOption {
                            label: label.to_owned(),
                            description: String::new(),
                            preview: None,
                            id: None,
                        })
                    } else if let Some(opt_obj) = opt.as_object() {
                        let label = opt_obj
                            .get("label")
                            .or_else(|| opt_obj.get("title"))
                            .and_then(Value::as_str)?
                            .trim();
                        if label.is_empty() {
                            return None;
                        }
                        Some(QuestionOption {
                            label: label.to_owned(),
                            description: opt_obj
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            preview: opt_obj
                                .get("preview")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            id: opt_obj
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        })
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let multi_select = obj
        .get("multiSelect")
        .or_else(|| obj.get("multi_select"))
        .and_then(Value::as_bool)
        .or(Some(false));
    let recommended_option = obj
        .get("recommendedOption")
        .or_else(|| obj.get("recommended_option"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let id = obj.get("id").and_then(Value::as_str).map(str::to_owned);
    Some(Question {
        question: question_text.to_owned(),
        options,
        multi_select,
        recommended_option,
        id,
    })
}

fn parse_ask_user_questions(prompt: &str, raw_questions: &Value) -> Vec<Question> {
    // 1. Solaris native single-question object:
    //    `{ "question": "...", "options"?: ["A", "B"] | [{ "label": "A", "description"?: "..." }], "multiSelect"?: bool }`
    if raw_questions.is_object()
        && raw_questions.get("questions").is_none()
        && (raw_questions.get("question").is_some() || raw_questions.get("options").is_some())
        && let Some(parsed) = parse_question_item(raw_questions, prompt)
    {
        return vec![parsed];
    }
    // 2. Direct array of questions (either structured `Question` or Solaris objects with string options).
    if let Some(arr) = raw_questions.as_array() {
        let parsed: Vec<Question> = arr
            .iter()
            .filter_map(|item| parse_question_item(item, ""))
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Ok(parsed) = serde_json::from_value::<Vec<Question>>(raw_questions.clone())
        && !parsed.is_empty()
    {
        return parsed;
    }
    // 3. Wrapped `{ "questions": [...] }` payload.
    if let Some(arr) = raw_questions.get("questions").and_then(Value::as_array) {
        let parsed: Vec<Question> = arr
            .iter()
            .filter_map(|item| parse_question_item(item, ""))
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(arr) = raw_questions.get("questions")
        && let Ok(parsed) = serde_json::from_value::<Vec<Question>>(arr.clone())
        && !parsed.is_empty()
    {
        return parsed;
    }
    let question_text = if prompt.trim().is_empty() {
        "Please provide your input:".to_owned()
    } else {
        prompt.to_owned()
    };
    vec![Question {
        question: question_text,
        options: Vec::new(),
        multi_select: Some(false),
        recommended_option: None,
        id: None,
    }]
}

fn settle_interaction_on_agent(agent: &mut AgentView, interaction_id: &str) -> bool {
    let mut changed = false;

    if let Some(pos) = agent.permission_queue.iter().position(|p| {
        p.request
            .request
            .meta
            .as_ref()
            .and_then(|m| m.get(INTERACTION_ID_META_KEY))
            .and_then(Value::as_str)
            == Some(interaction_id)
    }) {
        let was_front = pos == 0;
        let _ = agent.remove_permission(pos);
        if was_front {
            crate::app::root::dispatch::resolve_permission_queue_transition(agent);
        }
        changed = true;
    }

    if agent
        .question_view
        .as_ref()
        .is_some_and(|q| q.tool_call_id == interaction_id)
    {
        if let Some(q) = agent.take_question_view() {
            agent.promote_next_question_or_restore(q.stashed_prompt);
        }
        agent.cleanup_question_state();
        changed = true;
    }
    let before_q = agent.question_queue.len();
    agent
        .question_queue
        .retain(|q| q.tool_call_id != interaction_id);
    if agent.question_queue.len() != before_q {
        agent.session.question_pending = agent
            .question_view
            .as_ref()
            .is_some_and(|qv| !qv.is_advisory_reply_edit())
            || !agent.question_queue.is_empty();
        changed = true;
    }

    if agent.plan_approval_view.as_ref().is_some_and(|p| {
        if p.interaction_id.is_empty() {
            p.tool_call_id == interaction_id
        } else {
            p.interaction_id == interaction_id
        }
    }) {
        if let Some(mut pav) = agent.plan_approval_view.take() {
            pav.close_stale_waiter();
            agent.plan_next_comment_id = pav.next_comment_id;
            agent.prompt.restore(pav.stashed_prompt);
        }
        agent.line_viewer = None;
        agent.casual_commenting_range = None;
        agent.casual_editing_comment_id = None;
        changed = true;
    }

    for child in agent.subagent_views.values_mut() {
        changed |= settle_interaction_on_agent(child, interaction_id);
    }
    changed
}

/// Process a single [`RuntimeEventEnvelope`] from `RuntimeController`, mutating `app` in place.
/// Session-scoped envelopes (`session_id: Some(sid)`) route strictly to the root `AgentView`
/// bound to `sid` so multi-session events never cross-contaminate peer tabs.
/// Returns `true` when UI state changed and requires a frame redraw.
pub(crate) fn handle_runtime_event(envelope: RuntimeEventEnvelope, app: &mut AppView) -> bool {
    let target_sid = envelope.session_id.as_deref();
    let event = envelope.event;
    match event {
        RuntimeEvent::Snapshot(snap) => {
            let Some(root_id) = find_root_agent_for_snapshot(app, &snap.session_id) else {
                return false;
            };
            let mut snapshot_effects = Vec::new();
            if let Some(agent) = app.agents.get_mut(&root_id) {
                let same_session = agent
                    .session
                    .session_id
                    .as_ref()
                    .is_some_and(|sid| sid.0.as_ref() == snap.session_id);
                let replay = !same_session
                    || agent.scrollback.is_empty()
                    || agent.session.loading_replay;
                if same_session && !replay {
                    let running_pid = agent.session.current_prompt_id.clone();
                    if let Some((interject_id, version)) = agent
                        .session
                        .server_queue
                        .apply_server_update(snap.draft_queue.clone(), running_pid.as_deref())
                        && agent.session.state.is_turn_running()
                        && let (Some(session_id), Some(expected_turn_id)) = (
                            agent.session.session_id.clone(),
                            agent.session.current_prompt_id.clone(),
                        )
                    {
                        snapshot_effects.push(Effect::QueueInterject {
                            session_id,
                            expected_turn_id,
                            id: interject_id,
                            expected_version: version,
                            new_text: None,
                        });
                    }
                }
                apply_snapshot_to_agent(agent, &snap, replay);
                if same_session
                    && !replay
                    && matches!(
                        agent.session.state,
                        AgentState::TurnSubmitting
                            | AgentState::TurnRunning
                            | AgentState::TurnCancelling
                    )
                    && let Some(session_id) = agent.session.session_id.clone()
                {
                    snapshot_effects.push(Effect::ReconcileTurnOnSnapshot {
                        agent_id: root_id,
                        session_id,
                        binding_epoch: agent.session_binding_epoch,
                        prompt_id: agent.session.current_prompt_id.clone(),
                    });
                }
            } else {
                return false;
            }
            app.pending_effects.extend(snapshot_effects);
            true
        }

        RuntimeEvent::TextDelta {
            conversation_id,
            turn_id,
            request_ref,
            attempt,
            delta,
        } => {
            if delta.is_empty() {
                return false;
            }
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let meta = NotificationMeta {
                sampling_request_id: request_ref,
                sampling_attempt: attempt,
                ..NotificationMeta::default()
            };
            let update = event_model::SessionUpdate::AgentMessageChunk(event_model::ContentChunk::new(
                event_model::ContentBlock::Text(event_model::TextContent::new(delta)),
            ));
            if conversation_id == "main" {
                if !accept_turn_output(root, &turn_id) {
                    return false;
                }
                ensure_streaming_turn_active(root, &turn_id);
                root.session.handle_update(update, &meta, &mut root.scrollback);
            } else {
                ensure_child_subagent(root, &conversation_id, None);
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    info.activity_label = Some("Responding".to_owned());
                    info.last_progress_at = Instant::now();
                }
                if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                    ensure_streaming_turn_active(child, &turn_id);
                    child
                        .session
                        .handle_update(update, &meta, &mut child.scrollback);
                }
            }
            true
        }

        RuntimeEvent::ReasoningDelta {
            conversation_id,
            turn_id,
            request_ref,
            attempt,
            delta,
        } => {
            if delta.is_empty() {
                return false;
            }
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let meta = NotificationMeta {
                sampling_request_id: request_ref,
                sampling_attempt: attempt,
                ..NotificationMeta::default()
            };
            let update = event_model::SessionUpdate::AgentThoughtChunk(event_model::ContentChunk::new(
                event_model::ContentBlock::Text(event_model::TextContent::new(delta)),
            ));
            if conversation_id == "main" {
                if !accept_turn_output(root, &turn_id) {
                    return false;
                }
                ensure_streaming_turn_active(root, &turn_id);
                root.session.handle_update(update, &meta, &mut root.scrollback);
            } else {
                ensure_child_subagent(root, &conversation_id, None);
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    info.activity_label = Some("Thinking".to_owned());
                    info.last_progress_at = Instant::now();
                }
                if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                    ensure_streaming_turn_active(child, &turn_id);
                    child
                        .session
                        .handle_update(update, &meta, &mut child.scrollback);
                }
            }
            true
        }

        RuntimeEvent::AttemptRetry {
            conversation_id,
            turn_id,
            request_ref,
            purpose,
            failed_attempt,
            next_attempt,
            max_attempts,
            delay_ms,
            code,
            had_delta,
            detail,
            ..
        } => {
            if purpose != "turn" {
                return false;
            }
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let reason = format_attempt_retry_reason(&code, detail.as_deref());
            let retry_activity = TurnActivity::Retrying {
                attempt: next_attempt,
                max_retries: max_attempts,
                delay_ms,
                reason: reason.clone(),
            };
            if conversation_id == "main" {
                if let Some(ref tid) = turn_id {
                    ensure_streaming_turn_active(root, tid);
                }
                if !request_ref.is_empty() {
                    root.session.handle_sampling_attempt(
                        request_ref,
                        failed_attempt,
                        SamplingAttemptState::Discarded,
                        &mut root.scrollback,
                    );
                } else if had_delta {
                    root.session.discard_active_streaming_draft(&mut root.scrollback);
                }
                root.session.set_retry_activity(Some(retry_activity));
            } else {
                ensure_child_subagent(root, &conversation_id, None);
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    info.activity_label = Some(
                        crate::stream::tracker::format_retry_activity_core(
                            next_attempt,
                            max_attempts,
                            delay_ms,
                            &reason,
                        ),
                    );
                    info.last_progress_at = Instant::now();
                }
                if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                    if let Some(ref tid) = turn_id {
                        ensure_streaming_turn_active(child, tid);
                    }
                    if !request_ref.is_empty() {
                        child.session.handle_sampling_attempt(
                            request_ref,
                            failed_attempt,
                            SamplingAttemptState::Discarded,
                            &mut child.scrollback,
                        );
                    } else if had_delta {
                        child
                            .session
                            .discard_active_streaming_draft(&mut child.scrollback);
                    }
                    child.session.set_retry_activity(Some(retry_activity));
                }
            }
            true
        }

        RuntimeEvent::TurnStarted {
            conversation_id,
            turn_id,
            prompt_id,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            if conversation_id == "main" {
                let skip = app.agents.get(&root_id).is_some_and(|root| {
                    root.session.is_withdrawing_prompt()
                        || root.is_rewound_prompt(&turn_id)
                        || prompt_id
                            .as_deref()
                            .is_some_and(|pid| root.is_rewound_prompt(pid))
                });
                if skip {
                    return false;
                }
                if let Some(pid) = prompt_id.as_deref() {
                    retire_optimistic_echo_for_agent(app, root_id, pid);
                }
                retire_optimistic_echo_for_agent(app, root_id, &turn_id);
                let Some(root) = app.agents.get_mut(&root_id) else {
                    return false;
                };
                let effective_pid = prompt_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&turn_id);
                if root.session.state.is_idle() {
                    root.adopt_running_prompt(effective_pid.to_owned());
                    if !turn_id.is_empty() {
                        root.session.active_runtime_turn_id = Some(turn_id);
                    }
                } else if root.session.state.is_turn_submitting() {
                    let matches_submitting = match prompt_id.as_deref().filter(|s| !s.is_empty()) {
                        Some(pid) => root.session.current_prompt_id.as_deref() == Some(pid),
                        None => root.session.current_prompt_id.as_deref() == Some(turn_id.as_str()),
                    };
                    if matches_submitting {
                        root.session.state = AgentState::TurnRunning;
                        if !turn_id.is_empty() {
                            root.session.active_runtime_turn_id = Some(turn_id);
                        }
                    }
                } else if !turn_id.is_empty()
                    && (prompt_id.is_none()
                        || root.session.current_prompt_id.as_deref() == prompt_id.as_deref())
                {
                    root.session.active_runtime_turn_id = Some(turn_id);
                }
            } else {
                let Some(root) = app.agents.get_mut(&root_id) else {
                    return false;
                };
                ensure_child_subagent(root, &conversation_id, None);
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    let now = Instant::now();
                    if info.finished || info.turns.unwrap_or(0) == 0 {
                        info.started_at = now;
                    }
                    info.duration_ms = None;
                    info.finished = false;
                    info.status = None;
                    info.error = None;
                    info.turns = Some(info.turns.unwrap_or(0).saturating_add(1));
                    info.activity_label = Some("Thinking".to_owned());
                    info.last_progress_at = now;
                }
                if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                    ensure_streaming_turn_active(child, &turn_id);
                }
            }
            true
        }

        RuntimeEvent::TurnCompleted {
            conversation_id,
            turn_id,
            prompt_id,
            usage,
            structured_output: _,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let is_active = app.active_view == ActiveView::Agent(root_id);
            if conversation_id == "main" {
                let outcome = {
                    let Some(root) = app.agents.get_mut(&root_id) else {
                        return false;
                    };
                    root.session.session_usage = Some(usage);
                    let pid = resolve_durable_terminal_pid(root, &turn_id, prompt_id.as_deref());
                    root.finalize_turn_from_durable_terminal(&pid, Some("end_turn"), None)
                };
                app.apply_terminal_outcome(outcome, root_id, is_active);
            } else if let Some(root) = app.agents.get_mut(&root_id) {
                ensure_child_subagent(root, &conversation_id, None);
                let mut elapsed = root
                    .subagent_views
                    .get(&conversation_id)
                    .and_then(|child| child.turn_elapsed());
                let mut should_finalize_child = false;
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    info.tokens_used = Some(usage.totals.input_tokens + usage.totals.output_tokens);
                    info.last_progress_at = Instant::now();
                    let already_finalized = !turn_id.is_empty()
                        && info.last_finalized_turn_id.as_deref() == Some(turn_id.as_str());
                    if !already_finalized {
                        if elapsed.is_none() {
                            elapsed = if !info.finished && info.turns.unwrap_or(0) > 0 {
                                Some(info.started_at.elapsed())
                            } else {
                                info.duration_ms.map(Duration::from_millis)
                            };
                        }
                        let emit_parent_card = !info.finished
                            || info.last_finalized_turn_id.as_deref() != Some(turn_id.as_str());
                        info.finished = true;
                        info.pending_kill = false;
                        info.kill_requested_at = None;
                        info.status = Some(Arc::from("completed"));
                        info.activity_label = None;
                        info.duration_ms = elapsed.map(|d| d.as_millis() as u64);
                        if !turn_id.is_empty() {
                            info.last_finalized_turn_id = Some(Arc::from(turn_id.as_str()));
                        }
                        if emit_parent_card {
                            let description = info.description.to_string();
                            let kind = info.subagent_type.to_string();
                            let model = info.model.as_deref().map(str::to_owned);
                            let block = SubagentBlock::completed(
                                &description,
                                &conversation_id,
                                elapsed.unwrap_or_default(),
                            )
                            .with_identity(&kind, model);
                            root.scrollback.push_block(RenderBlock::Subagent(block));
                        }
                        should_finalize_child = true;
                    }
                }
                let (parent_label, parent_id) =
                    resolve_child_parent_delivery(&root.session.subagent_sessions, &conversation_id);
                if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                    child.session.session_usage = Some(usage);
                    if should_finalize_child {
                        let tid = (!turn_id.is_empty()).then_some(turn_id.as_str());
                        finalize_finished_child_view(
                            child,
                            elapsed,
                            tid,
                            &parent_label,
                            Some(&parent_id),
                        );
                    }
                }
            }
            true
        }

        RuntimeEvent::TurnFailed {
            conversation_id,
            turn_id,
            prompt_id,
            code,
            message,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let is_active = app.active_view == ActiveView::Agent(root_id);
            let detail = format_turn_failed_detail(&code, &message);
            if conversation_id == "main" {
                let outcome = {
                    let Some(root) = app.agents.get_mut(&root_id) else {
                        return false;
                    };
                    let pid = resolve_durable_terminal_pid(root, &turn_id, prompt_id.as_deref());
                    root.finalize_turn_from_durable_terminal(&pid, Some("error"), Some(&detail))
                };
                app.apply_terminal_outcome(outcome, root_id, is_active);
            } else if let Some(root) = app.agents.get_mut(&root_id) {
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    info.finished = true;
                    info.status = Some(Arc::from("failed"));
                    info.error = Some(Arc::from(detail.as_str()));
                    info.activity_label = None;
                }
                if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                    child.scrollback.push_block(RenderBlock::typed_notice(
                        NoticeTone::Error,
                        NoticeCategory::Lifecycle,
                        detail,
                        None,
                    ));
                    child.session.finish_turn(&mut child.scrollback);
                }
            }
            true
        }

        RuntimeEvent::TurnCancelled {
            conversation_id,
            turn_id,
            prompt_id,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let is_active = app.active_view == ActiveView::Agent(root_id);
            if conversation_id == "main" {
                let outcome = {
                    let Some(root) = app.agents.get_mut(&root_id) else {
                        return false;
                    };
                    if root.session.is_withdrawing_prompt()
                        || root.is_rewound_prompt(&turn_id)
                        || prompt_id
                            .as_deref()
                            .is_some_and(|pid| root.is_rewound_prompt(pid))
                    {
                        return false;
                    }
                    let pid = resolve_durable_terminal_pid(root, &turn_id, prompt_id.as_deref());
                    root.finalize_turn_from_durable_terminal(&pid, Some("cancelled"), None)
                };
                app.apply_terminal_outcome(outcome, root_id, is_active);
            } else if let Some(root) = app.agents.get_mut(&root_id) {
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    info.finished = true;
                    info.status = Some(Arc::from("cancelled"));
                    info.activity_label = None;
                }
                if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                    child.session.finish_turn(&mut child.scrollback);
                }
            }
            true
        }

        RuntimeEvent::SubagentUpdated(entry) => {
            if entry.conversation_id == "main" {
                return false;
            }
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            ensure_child_subagent(root, &entry.conversation_id, Some(&entry));
            true
        }

        RuntimeEvent::UserPromptAccepted {
            conversation_id,
            message_id,
            text,
            is_interjection,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            if conversation_id == "main"
                && let Some(ref mid) = message_id
            {
                retire_optimistic_echo_for_agent(app, root_id, mid);
            }
            if text.trim().is_empty() {
                return false;
            }
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let target: &mut AgentView = if conversation_id == "main" {
                // A steer is another accepted input in this turn.
                if is_interjection {
                    root.session.in_flight_prompt = None;
                }
                root
            } else {
                ensure_child_subagent(root, &conversation_id, None);
                let Some(child) = root.subagent_views.get_mut(&conversation_id) else {
                    return false;
                };
                child
            };
            if let Some(ref mid) = message_id
                && target.scrollback.iter_entries().any(|(_, entry)| {
                    matches!(
                        &entry.block,
                        RenderBlock::UserPrompt(block)
                            if block.message_id.as_deref() == Some(mid.as_str())
                    )
                })
            {
                return false;
            }
            target
                .session
                .tracker
                .finish_streaming_for_interjection(&mut target.scrollback);
            let mut block = if is_interjection {
                crate::scrollback::blocks::UserPromptBlock::interjection(text)
            } else {
                crate::scrollback::blocks::UserPromptBlock::new(text)
            };
            block.message_id = message_id;
            target.scrollback.push_block(RenderBlock::UserPrompt(block));
            true
        }

        RuntimeEvent::ConversationPhaseChanged {
            conversation_id,
            lifecycle,
            phase,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            if conversation_id != "main" {
                ensure_child_subagent(root, &conversation_id, None);
                let terminal = matches!(
                    lifecycle.as_str(),
                    "idle" | "closed" | "completed" | "failed" | "cancelled" | "terminated"
                );
                let abnormal_terminal =
                    matches!(lifecycle.as_str(), "failed" | "cancelled" | "terminated");
                let mut cancelled_elapsed: Option<Duration> = None;
                let mut settle_running_only = false;
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    info.last_progress_at = Instant::now();
                    if abnormal_terminal && !info.finished {
                        info.finished = true;
                        info.pending_kill = false;
                        info.kill_requested_at = None;
                        info.status = Some(Arc::from(lifecycle.as_str()));
                        info.activity_label = None;
                        let elapsed = info.display_elapsed();
                        info.duration_ms = Some(elapsed.as_millis() as u64);
                        let description = info.description.to_string();
                        let kind = info.subagent_type.to_string();
                        let model = info.model.as_deref().map(str::to_owned);
                        let err_msg = info.error.as_deref().map(str::to_owned);
                        let block = match lifecycle.as_str() {
                            "cancelled" | "terminated" => {
                                cancelled_elapsed = Some(elapsed);
                                SubagentBlock::cancelled(&description, &conversation_id, elapsed)
                            }
                            _ => SubagentBlock::failed(
                                &description,
                                &conversation_id,
                                elapsed,
                                err_msg,
                            ),
                        }
                        .with_identity(&kind, model);
                        root.scrollback.push_block(RenderBlock::Subagent(block));
                    } else if terminal {
                        // Normal `idle`/`closed`/`completed` lifecycle changes are NOT turn
                        // completions (`RuntimeEvent::TurnCompleted` owns the single child footer
                        // and parent completion card). Never push duplicate/0.0s `Worked for` rows.
                        if lifecycle == "closed" && !info.finished {
                            info.finished = true;
                            info.pending_kill = false;
                            info.kill_requested_at = None;
                            info.status = Some(Arc::from("completed"));
                            info.activity_label = None;
                        } else if info.finished {
                            info.activity_label = None;
                        }
                        settle_running_only = info.finished;
                    } else {
                        info.activity_label = match phase.as_str() {
                            "idle" | "" => None,
                            "thinking" | "sampling" => Some("Thinking".to_owned()),
                            "executing_tools" | "tool" => Some("Running tool".to_owned()),
                            other => Some(other.to_owned()),
                        };
                    }
                }
                if let Some(elapsed) = cancelled_elapsed {
                    if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                        finalize_cancelled_child_view(child, elapsed);
                    }
                } else if settle_running_only
                    && let Some(child) = root.subagent_views.get_mut(&conversation_id)
                {
                    child.scrollback.finish_all_running();
                }
            }
            true
        }

        RuntimeEvent::ToolCallState {
            conversation_id,
            turn_id,
            call_id,
            call_ref,
            tool_name,
            status,
            raw_input,
            raw_output,
            output_text,
            diff_preview,
            schedule,
            is_error,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let tracker_call_id = if !call_ref.is_empty() {
                call_ref
            } else {
                call_id
            };
            let lifecycle_str = match status {
                ToolCallLifecycle::Queued => "queued",
                ToolCallLifecycle::AwaitingApproval => "awaiting_approval",
                ToolCallLifecycle::Running => "running",
                ToolCallLifecycle::Backgrounded => "backgrounded",
                ToolCallLifecycle::Completed => "completed",
                ToolCallLifecycle::Failed => "failed",
                ToolCallLifecycle::Cancelled => "cancelled",
            };
            let meta = NotificationMeta::default();
            let kind = infer_tool_kind(&tool_name);
            let is_user_bash = conversation_id == "main" && root.bash_turn && tool_name == "bash";
            let plan_completion_report = (conversation_id == "main"
                && tool_name == "plan_control"
                && matches!(status, ToolCallLifecycle::Completed)
                && !is_error
                && raw_input
                    .as_ref()
                    .and_then(|input| input.get("action"))
                    .and_then(Value::as_str)
                    == Some("complete"))
            .then(|| {
                raw_input
                    .as_ref()
                    .and_then(|input| input.get("report"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .flatten();
            let mut tool_info = json!({
                "name": tool_name,
                "lifecycle": lifecycle_str,
            });
            if let Some(label) = resolve_tool_target_label(root, raw_input.as_ref()) {
                tool_info["targetLabel"] = Value::String(label);
            }
            if let Some(ref sched) = schedule {
                if let Some(ref ack) = sched.ack {
                    tool_info["scheduleAck"] = Value::String(ack.clone());
                }
                if sched.delivered {
                    tool_info["scheduleDelivered"] = Value::Bool(true);
                }
            }
            let mut tool_meta = event_model::Meta::new();
            if is_user_bash {
                // Harness-initiated `! <cmd>` tool calls carry the user-bash
                // marker at the top level of `_meta` (the canonical tool meta
                // nests separately under `grow/tool`).
                tool_meta.insert("bash_mode".into(), Value::Bool(true));
            }
            tool_meta.insert("grow/tool".into(), tool_info);

            let target: &mut AgentView = if conversation_id == "main" {
                if !accept_turn_output(root, &turn_id) {
                    return false;
                }
                ensure_streaming_turn_active(root, &turn_id);
                root
            } else {
                ensure_child_subagent(root, &conversation_id, None);
                if let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id) {
                    info.activity_label = Some(format_child_tool_activity(
                        &tool_name,
                        status,
                        raw_input.as_ref(),
                    ));
                    info.last_progress_at = Instant::now();
                }
                let Some(child) = root.subagent_views.get_mut(&conversation_id) else {
                    return false;
                };
                ensure_streaming_turn_active(child, &turn_id);
                child
            };

            if !target.session.tracker.has_active_tool(&tracker_call_id) {
                let mut call = event_model::ToolCall::new(tracker_call_id.clone(), tool_name.clone())
                    .kind(kind)
                    .status(event_model::ToolCallStatus::Pending)
                    .meta(Some(tool_meta.clone()));
                if let Some(ref input) = raw_input {
                    call = call.raw_input(Some(input.clone()));
                }
                target.session.handle_update(
                    event_model::SessionUpdate::ToolCall(call),
                    &meta,
                    &mut target.scrollback,
                );
            }

            let acp_status = match status {
                ToolCallLifecycle::Queued | ToolCallLifecycle::AwaitingApproval => {
                    event_model::ToolCallStatus::Pending
                }
                ToolCallLifecycle::Running | ToolCallLifecycle::Backgrounded => {
                    event_model::ToolCallStatus::InProgress
                }
                ToolCallLifecycle::Completed if !is_error => event_model::ToolCallStatus::Completed,
                ToolCallLifecycle::Completed
                | ToolCallLifecycle::Failed
                | ToolCallLifecycle::Cancelled => event_model::ToolCallStatus::Failed,
            };

            let mut contents: Vec<event_model::ToolCallContent> = Vec::new();
            if let Some(ref diff) = diff_preview
                && !diff.is_empty()
            {
                contents.push(event_model::ToolCallContent::from(diff.as_str()));
            }
            if let Some(ref out) = output_text
                && !out.is_empty()
            {
                contents.push(event_model::ToolCallContent::from(out.as_str()));
            }

            let mut fields = event_model::ToolCallUpdateFields::new().status(Some(acp_status));
            if let Some(input) = raw_input {
                fields = fields.raw_input(Some(input));
            }
            if !contents.is_empty() {
                fields = fields.content(Some(contents));
            }
            if let Some(structured) = raw_output {
                fields = fields.raw_output(Some(structured));
            } else if let Some(out) = output_text
                && kind != event_model::ToolKind::Edit
            {
                fields = fields.raw_output(Some(Value::String(out)));
            }
            target.session.handle_update(
                event_model::SessionUpdate::ToolCallUpdate(
                    event_model::ToolCallUpdate::new(tracker_call_id, fields).meta(Some(tool_meta)),
                ),
                &meta,
                &mut target.scrollback,
            );
            if let Some(report) = plan_completion_report {
                target.session.plan_completed = true;
                target.session.plan_mode_active = false;
                target.session.plan_phase = None;
                if let Some(preview) = target.plan_artifact_preview.as_mut() {
                    preview.completion_report = Some(report);
                }
            }
            true
        }

        RuntimeEvent::ToolProgress {
            conversation_id,
            turn_id,
            call_id,
            tool_name: _,
            message,
        } => {
            if message.is_empty() {
                return false;
            }
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let meta = NotificationMeta::default();
            let update = event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
                call_id,
                event_model::ToolCallUpdateFields::new()
                    .status(Some(event_model::ToolCallStatus::InProgress))
                    .content(Some(vec![event_model::ToolCallContent::from(message.as_str())])),
            ));
            if conversation_id == "main" {
                ensure_streaming_turn_active(root, &turn_id);
                root.session.handle_update(update, &meta, &mut root.scrollback);
            } else if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                ensure_streaming_turn_active(child, &turn_id);
                child
                    .session
                    .handle_update(update, &meta, &mut child.scrollback);
            }
            true
        }

        RuntimeEvent::InteractionRequested(prompt) => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let runtime = Arc::clone(&app.runtime);
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let owning_sid = target_sid
                .map(str::to_owned)
                .or_else(|| root.session.session_id.as_ref().map(|s| s.0.to_string()));
            match prompt {
                InteractionPrompt::ToolApproval {
                    interaction_id,
                    conversation_id,
                    call_id,
                    tool_name,
                    arguments,
                    reason,
                    diff_preview,
                    expires_at: _,
                    non_bypassable,
                } => {
                    if conversation_id == "main"
                        && root.session.is_always_approve()
                        && !non_bypassable
                    {
                        if let Ok(handle) = tokio::runtime::Handle::try_current() {
                            handle.spawn(async move {
                                let _ = runtime
                                    .resolve_interaction_for(
                                        owning_sid.as_deref(),
                                        &interaction_id,
                                        InteractionResolution::ToolApproval {
                                            approved: true,
                                            remember_rule: None,
                                            switch_mode: None,
                                            feedback: None,
                                        },
                                    )
                                    .await;
                            });
                        }
                        return false;
                    }
                    if !is_root_conversation(root, &conversation_id) {
                        ensure_child_subagent(root, &conversation_id, None);
                    }
                    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
                    let perm_state = build_tool_approval_view(
                        root,
                        &interaction_id,
                        &conversation_id,
                        &call_id,
                        &tool_name,
                        &arguments,
                        &reason,
                        diff_preview.as_deref(),
                        non_bypassable,
                        response_tx,
                    );
                    if root.permission_queue.is_empty() && root.permission_stashed_prompt.is_none()
                    {
                        root.permission_stashed_prompt = Some(root.prompt.stash());
                    }
                    root.push_permission(perm_state);

                    let tool_for_res = tool_name.clone();
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            if let Ok(resp) = response_rx.await {
                                let resolution =
                                    map_permission_response_to_resolution(&tool_for_res, resp);
                                let _ = runtime
                                    .resolve_interaction_for(
                                        owning_sid.as_deref(),
                                        &interaction_id,
                                        resolution,
                                    )
                                    .await;
                            }
                        });
                    }
                }

                InteractionPrompt::AskUser {
                    interaction_id,
                    conversation_id,
                    prompt,
                    questions,
                    expires_at: _,
                } => {
                    let is_root = is_root_conversation(root, &conversation_id);
                    if !is_root {
                        ensure_child_subagent(root, &conversation_id, None);
                    }
                    let parsed_questions = parse_ask_user_questions(&prompt, &questions);
                    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
                    let mode = if root.session.effective_plan_mode() {
                        AskUserQuestionMode::Plan
                    } else {
                        AskUserQuestionMode::Default
                    };
                    let source_sid = if is_root {
                        root.session
                            .session_id
                            .as_ref()
                            .map(|s| s.0.to_string())
                            .or_else(|| Some("main".to_owned()))
                    } else {
                        Some(conversation_id)
                    };
                    if root
                        .question_view
                        .as_ref()
                        .is_some_and(|qv| qv.local_kind.is_none())
                    {
                        let queued_qv = QuestionViewState::with_response_tx(
                            source_sid,
                            interaction_id.clone(),
                            parsed_questions,
                            crate::views::prompt_widget::StashedPrompt::default(),
                            Some(response_tx),
                            mode,
                        );
                        root.question_queue.push_back(queued_qv);
                        root.session.question_pending = true;
                    } else {
                        let stashed = if let Some(mut displaced) = root.take_question_view() {
                            if let Some(kind) = displaced.local_kind.take() {
                                if matches!(
                                    kind,
                                    crate::views::question_view::LocalQuestionKind::ProjectSelect { .. }
                                ) {
                                    root.pending_project_create = None;
                                }
                                root.scrollback.push_block(RenderBlock::typed_notice(
                                    NoticeTone::Info,
                                    NoticeCategory::Lifecycle,
                                    kind.displacement_notice().to_owned(),
                                    None,
                                ));
                            }
                            displaced.stashed_prompt
                        } else {
                            root.prompt.stash()
                        };
                        let qv = QuestionViewState::with_response_tx(
                            source_sid,
                            interaction_id.clone(),
                            parsed_questions,
                            stashed,
                            Some(response_tx),
                            mode,
                        );
                        root.replace_question_view(Some(qv));
                    }

                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            let resolution = match response_rx.await {
                                Ok(Ok(ext)) => {
                                    let answer = serde_json::from_str::<Value>(ext.0.get())
                                        .unwrap_or_else(|_| Value::String(ext.0.get().to_owned()));
                                    InteractionResolution::AskUser { answer }
                                }
                                Ok(Err(_)) | Err(_) => InteractionResolution::AskUser {
                                    answer: json!({ "cancelled": true }),
                                },
                            };
                            let _ = runtime
                                .resolve_interaction_for(
                                    owning_sid.as_deref(),
                                    &interaction_id,
                                    resolution,
                                )
                                .await;
                        });
                    }
                }

                InteractionPrompt::PlanApproval {
                    interaction_id,
                    conversation_id: _,
                    tool_call_id,
                    plan_markdown,
                    is_amendment,
                    submission_id,
                    artifact_revision,
                    artifact_hash,
                } => {
                    let session_id_str = root
                        .session
                        .session_id
                        .as_ref()
                        .map(|s| s.0.to_string())
                        .unwrap_or_else(|| "main".to_owned());

                    root.session.plan_mode_active = true;
                    root.session.plan_phase = Some(if is_amendment {
                        "amending".to_owned()
                    } else {
                        "awaiting_approval".to_owned()
                    });
                    root.plan_artifact_preview = Some(PlanArtifactPreview {
                        session_id: session_id_str.clone(),
                        binding_epoch: root.session_binding_epoch,
                        submission_id,
                        retained: true,
                        artifact_revision,
                        artifact_hash: artifact_hash.clone(),
                        plan_content: plan_markdown.clone(),
                        completion_report: None,
                    });

                    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
                    let stashed = root.prompt.stash();
                    let req = PlanApprovalExtRequest {
                        session_id: session_id_str,
                        tool_call_id,
                        plan_content: plan_markdown,
                        submission_id,
                        artifact_revision,
                        artifact_hash,
                    };
                    let mut approval = PlanApprovalViewState::new(req, stashed, response_tx);
                    approval.interaction_id = interaction_id.clone();
                    root.plan_approval_view = Some(approval);
                    root.show_plan_preview_if_available();

                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            let Ok(Ok(ext)) = response_rx.await else {
                                return;
                            };
                            let parsed =
                                serde_json::from_str::<PlanApprovalExtResponse>(ext.0.get()).ok();
                            let resolution = match parsed {
                                Some(resp) => {
                                    let outcome = match resp.outcome {
                                        PlanApprovalOutcome::Approved => {
                                            grow_runtime::PlanApprovalOutcome::Approved
                                        }
                                        PlanApprovalOutcome::Cancelled => {
                                            grow_runtime::PlanApprovalOutcome::Cancelled
                                        }
                                        PlanApprovalOutcome::Abandoned => {
                                            grow_runtime::PlanApprovalOutcome::Abandoned
                                        }
                                        PlanApprovalOutcome::Deferred => {
                                            grow_runtime::PlanApprovalOutcome::Deferred
                                        }
                                    };
                                    InteractionResolution::PlanApproval {
                                        outcome,
                                        feedback: resp.feedback,
                                        submission_id: Some(resp.submission_id),
                                        decision_id: Some(resp.decision_id),
                                    }
                                }
                                None => InteractionResolution::PlanApproval {
                                    outcome: grow_runtime::PlanApprovalOutcome::Cancelled,
                                    feedback: None,
                                    submission_id: Some(submission_id),
                                    decision_id: None,
                                },
                            };
                            let _ = runtime
                                .resolve_interaction_for(
                                    owning_sid.as_deref(),
                                    &interaction_id,
                                    resolution,
                                )
                                .await;
                        });
                    }
                }
            }
            true
        }

        RuntimeEvent::InteractionSettled {
            interaction_id,
            status: _,
        } => {
            let mut changed = false;
            for agent in app.agents.values_mut() {
                changed |= settle_interaction_on_agent(agent, &interaction_id);
            }
            changed
        }

        RuntimeEvent::PlanDecisionAccepted { session_id, receipt } => {
            let Some(root_id) =
                resolve_target_root_agent_id(app, target_sid.or(Some(session_id.as_str())))
            else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let receipt = serde_json::to_value(&receipt).unwrap_or(Value::Null);
            root.confirm_plan_decision_receipt(&receipt)
        }

        RuntimeEvent::CompactionStarted {
            conversation_id,
            trigger: _,
            focus: _,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            if conversation_id == "main" {
                root.session
                    .set_compaction_activity(Some(TurnActivity::AutoCompacting));
            } else if let Some(child) = root.subagent_views.get_mut(&conversation_id) {
                child
                    .session
                    .set_compaction_activity(Some(TurnActivity::AutoCompacting));
            }
            true
        }

        RuntimeEvent::CompactionSettled {
            conversation_id,
            trigger: _,
            compacted,
            before_tokens,
            after_tokens,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            let target = if conversation_id == "main" {
                Some(root)
            } else {
                root.subagent_views
                    .get_mut(&conversation_id)
                    .map(Box::as_mut)
            };
            if let Some(agent) = target {
                agent.session.set_compaction_activity(None);
                if compacted {
                    let before = before_tokens.unwrap_or(0);
                    let after = after_tokens.unwrap_or(0);
                    let block = if before > 0 || after > 0 {
                        RenderBlock::session_event_with_id(
                            SessionEvent::CompactionCompleted {
                                tokens_before: before,
                                tokens_after: after,
                                elapsed_ms: None,
                            },
                            None,
                        )
                    } else {
                        RenderBlock::typed_notice(
                            NoticeTone::Info,
                            NoticeCategory::Lifecycle,
                            "Conversation context compacted".to_owned(),
                            None,
                        )
                    };
                    agent
                        .session
                        .record_compaction_block(block, &mut agent.scrollback);
                }
            }
            true
        }

        RuntimeEvent::ContextUpdated(ctx) => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            if let Some(root) = app.agents.get_mut(&root_id) {
                root.apply_full_context_info(ctx);
                return true;
            }
            false
        }

        RuntimeEvent::UsageUpdated(usage) => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            if let Some(root) = app.agents.get_mut(&root_id) {
                root.session.session_usage = Some(usage);
                return true;
            }
            false
        }

        RuntimeEvent::TaskBoardUpdated {
            conversation_id,
            rev,
            active_headline,
            todos,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            if conversation_id == "main" {
                root.todo
                    .update_task_board_with_rev(todos, rev, active_headline);
            } else {
                ensure_child_subagent(root, &conversation_id, None);
                let applied = root.subagent_views.get_mut(&conversation_id).is_none_or(
                    |child| {
                        child.todo.update_task_board_with_rev(
                            todos.clone(),
                            rev,
                            active_headline.clone(),
                        )
                    },
                );
                if applied
                    && let Some(info) = root.session.subagent_sessions.get_mut(&conversation_id)
                {
                    info.active_headline = active_headline
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    info.task_board_counts =
                        crate::views::todo_pane::TodoCounts::from_items(&todos);
                    if let Some(r) = rev {
                        info.task_board_rev = Some(r);
                    }
                    info.last_progress_at = Instant::now();
                }
            }
            true
        }

        RuntimeEvent::AgentChanged {
            session_id,
            agent_name,
        } => {
            let Some(root_id) =
                resolve_target_root_agent_id(app, target_sid.or(Some(session_id.as_str())))
            else {
                return false;
            };
            let mut updated = false;
            if let Some(root) = app.agents.get_mut(&root_id) {
                root.session.apply_agent_name(Some(agent_name.clone()));
                root.session.resolve_agent_control(&agent_name);
                apply_deferred_authoritative_controls(root);
                root.scrollback.push_block(RenderBlock::typed_notice(
                    NoticeTone::Info,
                    NoticeCategory::Control,
                    format!("Switched Agent to {agent_name}"),
                    None,
                ));
                updated = true;
            }
            if updated {
                let effects =
                    crate::app::root::dispatch::maybe_drain_queue_and_note_peek(app, root_id);
                app.pending_effects.extend(effects);
                return true;
            }
            false
        }

        RuntimeEvent::BehaviorChanged {
            session_id,
            behavior,
        } => {
            let Some(root_id) =
                resolve_target_root_agent_id(app, target_sid.or(Some(session_id.as_str())))
            else {
                return false;
            };
            let mut updated = false;
            if let Some(root) = app.agents.get_mut(&root_id) {
                root.session.apply_behavior_direct(behavior);
                if root.session.tracker.behavior_availability().is_none() {
                    root.session
                        .tracker
                        .set_behavior_availability(runtime_behavior_availability(behavior));
                } else {
                    root.session
                        .tracker
                        .update_behavior_availability_current(behavior);
                }
                root.session.resolve_in_flight_behavior(
                    behavior,
                    crate::app::session::BehaviorControlResolution::Applied,
                    None,
                );
                if root.session.deferred_session_mode == Some(behavior) {
                    root.session.deferred_session_mode = None;
                }
                apply_deferred_authoritative_controls(root);
                updated = true;
            }
            if updated {
                let effects =
                    crate::app::root::dispatch::maybe_drain_queue_and_note_peek(app, root_id);
                app.pending_effects.extend(effects);
                return true;
            }
            false
        }

        RuntimeEvent::BehaviorAvailabilityChanged(availability) => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let accepted = if let Some(root) = app.agents.get_mut(&root_id) {
                root.session
                    .tracker
                    .apply_behavior_availability(availability)
            } else {
                false
            };
            if accepted {
                crate::app::root::dispatch::refresh_open_settings_modals(app);
            }
            accepted
        }

        RuntimeEvent::ModelChanged {
            session_id,
            model_id,
            effort,
        } => {
            let Some(root_id) =
                resolve_target_root_agent_id(app, target_sid.or(Some(session_id.as_str())))
            else {
                return false;
            };
            let mut updated = false;
            if let Some(root) = app.agents.get_mut(&root_id) {
                let was_running = root.session.state.is_turn_running();
                let mid = ModelId::new(model_id);
                root.session.models.set_current(mid.clone(), effort);
                let resolved_pending = root.session.resolve_sampling_control(&mid, effort);
                apply_deferred_authoritative_controls(root);
                if was_running && resolved_pending {
                    let label = root
                        .session
                        .models
                        .prompt_label(crate::appearance::cache::load_show_model_provider())
                        .unwrap_or_else(|| mid.0.to_string());
                    root.show_toast(&format!("\u{2713} Model switched: {label}"));
                }
                updated = true;
            }
            if updated {
                let effects =
                    crate::app::root::dispatch::maybe_drain_queue_and_note_peek(app, root_id);
                app.pending_effects.extend(effects);
                return true;
            }
            false
        }

        RuntimeEvent::PermissionModeChanged { session_id, mode } => {
            let Some(root_id) =
                resolve_target_root_agent_id(app, target_sid.or(Some(session_id.as_str())))
            else {
                return false;
            };
            if let Some(root) = app.agents.get_mut(&root_id) {
                root.session.permission_mode = mode;
                crate::app::root::dispatch::refresh_open_settings_modals(app);
                return true;
            }
            false
        }

        RuntimeEvent::SessionTitleUpdated {
            session_id,
            title,
            is_manual,
        } => {
            let Some(root_id) =
                resolve_target_root_agent_id(app, target_sid.or(Some(session_id.as_str())))
            else {
                return false;
            };
            let Some(clean) =
                crate::views::session_title::clean_single_line_session_title(&title)
            else {
                return false;
            };
            if let Some(root) = app.agents.get_mut(&root_id) {
                root.generated_session_title = Some(clean.clone());
                if is_manual {
                    root.display_name = Some(clean);
                }
                return true;
            }
            false
        }

        RuntimeEvent::GoalUpdated(goal) => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            if let Some(root) = app.agents.get_mut(&root_id) {
                root.session.goal_state = goal.as_ref().map(|g| {
                    let prev_floor = root
                        .session
                        .goal_state
                        .as_ref()
                        .filter(|prev| {
                            !g.created_at.trim().is_empty() && prev.created_at == g.created_at
                        })
                        .map(|prev| prev.live_elapsed_ms())
                        .unwrap_or(0);
                    GoalDisplayState::from_runtime_goal(g, prev_floor)
                });
                return true;
            }
            false
        }

        RuntimeEvent::QueueUpdated(items) => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let mut updated = false;
            let mut pending_interject: Option<Effect> = None;
            if let Some(root) = app.agents.get_mut(&root_id) {
                let running_pid = root.session.current_prompt_id.clone();
                let confirmed_submitting = root.session.state.is_turn_submitting()
                    && root
                        .session
                        .current_prompt_id
                        .as_deref()
                        .is_some_and(|pid| items.iter().any(|item| item.id == pid));
                if let Some((interject_id, version)) = root
                    .session
                    .server_queue
                    .apply_server_update(items, running_pid.as_deref())
                    && root.session.state.is_turn_running()
                    && let (Some(session_id), Some(expected_turn_id)) = (
                        root.session.session_id.clone(),
                        root.session.current_prompt_id.clone(),
                    )
                {
                    pending_interject = Some(Effect::QueueInterject {
                        session_id,
                        expected_turn_id,
                        id: interject_id,
                        expected_version: version,
                        new_text: None,
                    });
                }
                if confirmed_submitting {
                    root.session.state = AgentState::Idle;
                    root.session.current_prompt_id = None;
                    root.session.active_runtime_turn_id = None;
                    root.session.in_flight_prompt = None;
                    root.mark_turn_finished();
                }
                root.sync_queue_pane();
                updated = true;
            }
            if let Some(effect) = pending_interject {
                app.pending_effects.push(effect);
            }
            if updated {
                let effects =
                    crate::app::root::dispatch::maybe_drain_queue_and_note_peek(app, root_id);
                app.pending_effects.extend(effects);
                return true;
            }
            false
        }

        RuntimeEvent::ScheduledTasksUpdated(tasks) => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            if let Some(root) = app.agents.get_mut(&root_id) {
                root.session.apply_scheduled_tasks_snapshot(&tasks);
                return true;
            }
            false
        }

        RuntimeEvent::BackgroundTasksUpdated(tasks) => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            if let Some(root) = app.agents.get_mut(&root_id) {
                sync_bg_tasks(root, &tasks);
                return true;
            }
            false
        }

        RuntimeEvent::MonitorEventLogged {
            task_id,
            description,
            raw_text,
        } => {
            let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                return false;
            };
            let Some(root) = app.agents.get_mut(&root_id) else {
                return false;
            };
            if let Some(task) = root.session.bg_tasks.get_mut(&task_id) {
                task.append_stdout(&raw_text);
            }
            if !raw_text.trim().is_empty() {
                let mut block = NoticeBlock::new(format!(
                    "Monitor ({}) · {}",
                    if description.is_empty() {
                        task_id.as_str()
                    } else {
                        description.as_str()
                    },
                    raw_text.trim()
                ));
                let _ = &mut block;
                root.scrollback.push_block(RenderBlock::Notice(block));
            }
            true
        }

        RuntimeEvent::McpInitProgress {
            connected,
            total,
            ready: _,
        } => {
            let mut changed = false;
            for agent in app.agents.values_mut() {
                if total > 0 && connected < total {
                    agent
                        .session
                        .update_mcp_init_progress(total as u32, connected as u32);
                    changed = true;
                } else if agent.session.clear_mcp_init_progress() {
                    changed = true;
                }
            }
            changed
        }

        RuntimeEvent::McpServersUpdated(resp) => {
            let converted = crate::views::mcps_modal::convert_runtime_list_response(resp);
            let mut changed = false;
            for agent in app.agents.values_mut() {
                if let Some(ref mut modal) = agent.extensions_modal {
                    modal.mcps_data =
                        crate::views::extensions_modal::TabDataState::Loaded(converted.clone());
                    changed = true;
                }
            }
            changed
        }

        RuntimeEvent::SkillsUpdated {
            skills,
            session_overrides,
        } => {
            let mut changed = false;
            let skill_cmds: Vec<event_model::AvailableCommand> = skills
                .iter()
                .filter(|s| s.enabled && s.user_invocable)
                .map(skill_to_available_command)
                .collect();
            for agent in app.agents.values_mut() {
                if let Some(ref mut modal) = agent.extensions_modal {
                    modal.skills_data =
                        crate::views::extensions_modal::TabDataState::Loaded(skills.clone());
                    modal.skills_session_overrides = session_overrides.clone();
                }
                let preserved_non_skills: Vec<event_model::AvailableCommand> = agent
                    .session
                    .available_commands
                    .iter()
                    .filter(|cmd| {
                        let is_skill = cmd.meta.as_ref().is_some_and(|m| {
                            m.get("grow/commandSource").and_then(Value::as_str) == Some("skill")
                                || (m.get("path").is_some() && m.get("scope").is_some())
                        });
                        !is_skill
                    })
                    .cloned()
                    .collect();
                let mut merged = skill_cmds.clone();
                merged.extend(preserved_non_skills);
                agent.session.available_commands = merged;
                agent.session.available_commands_generation += 1;
                changed = true;
            }
            changed
        }

        RuntimeEvent::HooksUpdated(resp) => {
            let mut changed = false;
            for agent in app.agents.values_mut() {
                if let Some(ref mut modal) = agent.extensions_modal {
                    modal.hooks_data =
                        crate::views::extensions_modal::TabDataState::Loaded(resp.clone());
                    changed = true;
                }
            }
            changed
        }

        RuntimeEvent::ModelsUpdated(model_state) => {
            let mut available = indexmap::IndexMap::new();
            for m in model_state.available_models {
                available.insert(m.model_id.clone(), m);
            }
            if target_sid.is_some() {
                let Some(root_id) = resolve_target_root_agent_id(app, target_sid) else {
                    return false;
                };
                let Some(agent) = app.agents.get_mut(&root_id) else {
                    return false;
                };
                agent.session.models.available = available;
                agent.session.models.current = Some(model_state.current_model_id);
                agent.session.models.reasoning_effort = model_state.current_effort;
                true
            } else {
                let fallback = Some(model_state.current_model_id);
                let mut changed = false;
                for agent in app.agents.values_mut() {
                    let current = agent
                        .session
                        .models
                        .current
                        .clone()
                        .filter(|id| available.contains_key(id))
                        .or_else(|| fallback.clone());
                    let prev_effort = agent.session.models.reasoning_effort;
                    agent.session.models.available = available.clone();
                    agent.session.models.current = current;
                    if let Some(eff) = prev_effort {
                        let still_supported = agent
                            .session
                            .models
                            .reasoning_effort_options()
                            .iter()
                            .any(|opt| opt.effort == eff);
                        if !still_supported {
                            agent.session.models.reasoning_effort = None;
                        }
                    }
                    changed = true;
                }
                changed
            }
        }

        RuntimeEvent::ConfigReloaded { .. } | RuntimeEvent::ToolsChanged { .. } => false,

        RuntimeEvent::ConfigReloadWarning { message } => {
            if let Some(root_id) = active_or_first_root_agent_id(app)
                && let Some(root) = app.agents.get_mut(&root_id)
            {
                root.scrollback.push_block(RenderBlock::typed_notice(
                    NoticeTone::Warning,
                    NoticeCategory::Control,
                    format!("Config hot-reload skipped: {message}"),
                    None,
                ));
                return true;
            }
            false
        }
    }
}

/// Helper to build a default `ModelState` from `RuntimeConfig`.
pub(crate) fn model_state_from_runtime_config(cfg: &grow_runtime::RuntimeConfig) -> ModelState {
    let mut available = indexmap::IndexMap::new();
    for entry in cfg.models.values() {
        let info = grow_runtime::types::ModelInfo::from_resolved(entry);
        available.insert(info.model_id.clone(), info);
    }
    let fallback = cfg
        .default_model
        .as_ref()
        .map(|m| ModelId::new(m.clone()))
        .or_else(|| available.keys().next().cloned());
    let mut state = ModelState::default();
    state.update_catalog(available, fallback);
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::agent_view::test_agent_view;

    #[test]
    fn parse_ask_user_questions_supports_solaris_native_schema_and_variants() {
        // Solaris native single-object schema with string options + multiSelect.
        let solaris_single = json!({
            "question": "Which module should we refactor first?",
            "options": ["runtime", "pager"],
            "multiSelect": true
        });
        let qs = parse_ask_user_questions("", &solaris_single);
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].question, "Which module should we refactor first?");
        assert_eq!(qs[0].options.len(), 2);
        assert_eq!(qs[0].options[0].label, "runtime");
        assert_eq!(qs[0].options[1].label, "pager");
        assert_eq!(qs[0].multi_select, Some(true));

        // Solaris native single-object schema with option objects.
        let solaris_objs = json!({
            "question": "Pick deployment mode",
            "options": [
                { "label": "Canary", "description": "Roll out to 5%" },
                { "label": "Full", "description": "Roll out to 100%" }
            ]
        });
        let qs = parse_ask_user_questions("", &solaris_objs);
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].options[0].label, "Canary");
        assert_eq!(qs[0].options[0].description, "Roll out to 5%");

        // Free-form Solaris question without options must not fabricate a fake "Continue" option.
        let freeform = json!({ "question": "Enter the target commit SHA" });
        let qs = parse_ask_user_questions("", &freeform);
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].question, "Enter the target commit SHA");
        assert!(qs[0].options.is_empty());
    }

    #[test]
    fn plan_approval_settles_by_interaction_id_and_keeps_tool_call_id_for_anchor() {
        let mut agent = test_agent_view(Some("sess-plan"), "/tmp".into());
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let mut view = PlanApprovalViewState::new(
            PlanApprovalExtRequest {
                session_id: "sess-plan".into(),
                tool_call_id: "call-plan-ref".into(),
                plan_content: "# Plan".into(),
                submission_id: 1,
                artifact_revision: 1,
                artifact_hash: "a".repeat(64),
            },
            agent.prompt.stash(),
            tx,
        );
        view.interaction_id = "int-plan".into();
        agent.plan_approval_view = Some(view);

        assert!(
            !settle_interaction_on_agent(&mut agent, "call-plan-ref"),
            "tool call ref must not settle the interaction"
        );
        assert!(agent.plan_approval_view.is_some());
        assert!(settle_interaction_on_agent(&mut agent, "int-plan"));
        assert!(agent.plan_approval_view.is_none());
    }

    #[test]
    fn concurrent_ask_user_prompts_queue_and_promote_without_cancelling_first() {
        let mut agent = test_agent_view(Some("sess-q"), "/tmp".into());
        let (tx1, mut rx1) = tokio::sync::oneshot::channel();
        let (tx2, mut rx2) = tokio::sync::oneshot::channel();
        let q1 = parse_ask_user_questions("", &json!({ "question": "First?", "options": ["A"] }));
        let q2 = parse_ask_user_questions("", &json!({ "question": "Second?", "options": ["B"] }));

        let qv1 = QuestionViewState::with_response_tx(
            Some("sub-1".into()),
            "int-1".into(),
            q1,
            agent.prompt.stash(),
            Some(tx1),
            AskUserQuestionMode::Default,
        );
        agent.replace_question_view(Some(qv1));

        // Second concurrent question is pushed onto question_queue, leaving first intact.
        let qv2 = QuestionViewState::with_response_tx(
            Some("sub-2".into()),
            "int-2".into(),
            q2,
            crate::views::prompt_widget::StashedPrompt::default(),
            Some(tx2),
            AskUserQuestionMode::Default,
        );
        agent.question_queue.push_back(qv2);
        assert_eq!(agent.question_view.as_ref().unwrap().tool_call_id, "int-1");
        assert_eq!(agent.question_queue.len(), 1);
        assert!(rx1.try_recv().is_err(), "first question must NOT be cancelled");
        assert!(rx2.try_recv().is_err(), "second question must remain pending");

        // Settling the first promotes the second automatically.
        assert!(settle_interaction_on_agent(&mut agent, "int-1"));
        assert_eq!(agent.question_view.as_ref().unwrap().tool_call_id, "int-2");
        assert!(agent.question_queue.is_empty());
        assert!(agent.session.question_pending);

        // Settling the second clears question_pending cleanly.
        assert!(settle_interaction_on_agent(&mut agent, "int-2"));
        assert!(agent.question_view.is_none());
        assert!(!agent.session.question_pending);
    }

    #[test]
    fn behavior_changed_clears_control_latch_and_drains_idle_queue() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Switch behavior to Orchestrator (sets controls.behavior.in_flight).
        let switch_effects = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SetBehaviorMode(tools::types::BehaviorId::Orchestrator),
            &mut app,
        );
        assert!(matches!(
            switch_effects.as_slice(),
            [Effect::SwitchBehavior {
                mode: tools::types::BehaviorId::Orchestrator,
                ..
            }]
        ));
        assert_eq!(
            app.agents[&id].session.behavior_control_target(),
            Some(tools::types::BehaviorId::Orchestrator)
        );

        // User submits a prompt while behavior switch is still in flight -> held in local queue.
        let queued_effects = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SendPrompt("hello orchestrator".into()),
            &mut app,
        );
        assert!(queued_effects.is_empty());
        assert_eq!(app.agents[&id].session.pending_prompts.len(), 1);

        // Authoritative RuntimeEvent::BehaviorChanged arrives -> clears latch and drains queued prompt!
        let changed = handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::BehaviorChanged {
                    session_id: sid.0.to_string(),
                    behavior: tools::types::BehaviorId::Orchestrator,
                },
            ),
            &mut app,
        );
        assert!(changed);
        assert!(app.agents[&id].session.behavior_control_target().is_none());
        assert!(app.agents[&id].session.deferred_session_mode.is_none());
        assert!(!app.agents[&id].session.controls_pending());
        assert!(
            app.pending_effects.iter().any(|e| matches!(
                e,
                Effect::SendPrompt { text, .. } if text == "hello orchestrator"
            )),
            "BehaviorChanged must drain queued prompt immediately: {:?}",
            app.pending_effects
        );
    }

    #[test]
    fn model_changed_resolves_effort_patch_and_drains_idle_queue() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();
        let model_id = ModelId::new("test-model");
        app.agents
            .get_mut(&id)
            .unwrap()
            .session
            .models
            .set_current(model_id.clone(), Some(grow_runtime::ReasoningEffort::Medium));

        // Enqueue an effort_patch sampling control.
        let _ = app
            .agents
            .get_mut(&id)
            .unwrap()
            .session
            .enqueue_control(crate::app::session::PendingSessionControl::Model {
                model_id: model_id.clone(),
                effort: Some(grow_runtime::ReasoningEffort::High),
                effort_patch: true,
            });
        assert!(app.agents[&id].session.controls_pending());

        // Prompt submitted while effort switch is pending queues locally.
        let queued = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SendPrompt("after effort".into()),
            &mut app,
        );
        assert!(queued.is_empty());
        assert_eq!(app.agents[&id].session.pending_prompts.len(), 1);

        // RuntimeEvent::ModelChanged resolves the effort_patch control and drains the queue.
        let changed = handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ModelChanged {
                    session_id: sid.0.to_string(),
                    model_id: "test-model".into(),
                    effort: Some(grow_runtime::ReasoningEffort::High),
                },
            ),
            &mut app,
        );
        assert!(changed);
        assert!(
            !app.agents[&id].session.controls_pending(),
            "effort_patch sampling control must resolve on matching ModelChanged"
        );
        assert!(app.pending_effects.iter().any(|e| matches!(
            e,
            Effect::SendPrompt { text, .. } if text == "after effort"
        )));
    }

    #[test]
    fn session_title_updated_drives_terminal_title_and_ignores_untitled_placeholder() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Snapshot carrying placeholder "Untitled session" must not poison generated_session_title.
        let mut snap = grow_runtime::SessionRuntimeSnapshot {
            session_id: sid.0.to_string(),
            title: "Untitled session".into(),
            manual_title: false,
            cwd: PathBuf::from("/tmp"),
            worktree_path: None,
            behavior: tools::types::BehaviorId::Normal,
            behavior_availability: None,
            permission_mode: grow_runtime::PermissionMode::Ask,
            agent_name: "grow".into(),
            model_state: grow_runtime::types::SessionModelState::new("test-model", Vec::new()),
            context: grow_runtime::types::ContextInfo::default(),
            usage: grow_runtime::types::PromptUsage::default(),
            active_headline: None,
            task_board_rev: None,
            todos: Vec::new(),
            goal: None,
            draft_queue: Vec::new(),
            scheduled_tasks: Vec::new(),
            background_tasks: Vec::new(),
            subagents: Vec::new(),
            available_tools: Vec::new(),
            safe_points: Vec::new(),
            history: grow_runtime::HistoryMeta::default(),
        };
        apply_snapshot_to_agent(app.agents.get_mut(&id).unwrap(), &snap, false);
        assert_eq!(app.agents[&id].generated_session_title, None);

        // Live SessionTitleUpdated updates generated_session_title and terminal OSC title.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SessionTitleUpdated {
                    session_id: sid.0.to_string(),
                    title: "Fix dashboard shortcut".into(),
                    is_manual: false,
                },
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id].generated_session_title.as_deref(),
            Some("Fix dashboard shortcut")
        );
        assert_eq!(app.agents[&id].display_name, None);
        app.update_notifications(crate::motion::FrameStamp::default());
        let title_esc = app.pending_notification_escapes.as_deref().unwrap_or("");
        assert!(
            title_esc.contains("Fix dashboard shortcut - grow"),
            "terminal title escape must include live session title: {title_esc:?}"
        );

        // Manual rename updates both display_name and generated_session_title.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SessionTitleUpdated {
                    session_id: sid.0.to_string(),
                    title: "Pinned title".into(),
                    is_manual: true,
                },
            ),
            &mut app,
        ));
        assert_eq!(app.agents[&id].display_name.as_deref(), Some("Pinned title"));

        // Non-placeholder title on snapshot hydrates generated_session_title when display_name is absent.
        app.agents.get_mut(&id).unwrap().display_name = None;
        snap.title = "Resumed topic".into();
        snap.manual_title = false;
        apply_snapshot_to_agent(app.agents.get_mut(&id).unwrap(), &snap, false);
        assert_eq!(
            app.agents[&id].generated_session_title.as_deref(),
            Some("Resumed topic")
        );
        assert_eq!(app.agents[&id].display_name, None);

        // Cold resume with `manual_title = true` restores both display_name and generated_session_title.
        snap.title = "Manual Cold Title".into();
        snap.manual_title = true;
        apply_snapshot_to_agent(app.agents.get_mut(&id).unwrap(), &snap, false);
        assert_eq!(
            app.agents[&id].display_name.as_deref(),
            Some("Manual Cold Title")
        );
        assert_eq!(
            app.agents[&id].generated_session_title.as_deref(),
            Some("Manual Cold Title")
        );

        // Existing live display_name must never be clobbered by a subsequent snapshot.
        snap.title = "Older Snapshot Title".into();
        snap.manual_title = true;
        apply_snapshot_to_agent(app.agents.get_mut(&id).unwrap(), &snap, false);
        assert_eq!(
            app.agents[&id].display_name.as_deref(),
            Some("Manual Cold Title")
        );
        assert_eq!(
            crate::views::session_title::usable_snapshot_title(&snap).as_deref(),
            Some("Older Snapshot Title")
        );
        snap.title = "  Untitled session  ".into();
        assert_eq!(
            crate::views::session_title::usable_snapshot_title(&snap),
            None
        );
        snap.title = "Line 1\n  Line 2".into();
        assert_eq!(
            crate::views::session_title::usable_snapshot_title(&snap).as_deref(),
            Some("Line 1 Line 2")
        );
    }

    #[test]
    fn legacy_ctrl_4_and_chinese_ime_open_dashboard_via_app_handle_input() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let legacy_0x1c = crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('4'),
            crossterm::event::KeyModifiers::CONTROL,
        ));
        assert!(matches!(
            app.handle_input(&legacy_0x1c),
            crate::app::root::InputOutcome::Action(crate::app::actions::Action::OpenDashboard)
        ));

        let chinese_ime = crossterm::event::Event::Key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('、'),
            crossterm::event::KeyModifiers::CONTROL,
        ));
        assert!(matches!(
            app.handle_input(&chinese_ime),
            crate::app::root::InputOutcome::Action(crate::app::actions::Action::OpenDashboard)
        ));
    }

    #[test]
    fn root_always_approve_does_not_auto_approve_child_tool_approval() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();
        app.agents.get_mut(&id).unwrap().session.permission_mode =
            grow_runtime::PermissionMode::AlwaysApprove;

        let changed = handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                    interaction_id: "int-child-1".into(),
                    conversation_id: "conv_child_1".into(),
                    call_id: "call-1".into(),
                    tool_name: "run_terminal_command".into(),
                    arguments: json!({"command": "echo hi"}),
                    reason: "Approve child shell call".into(),
                    diff_preview: None,
                    expires_at: None,
                    non_bypassable: false,
                }),
            ),
            &mut app,
        );
        assert!(changed);
        assert_eq!(
            app.agents[&id].permission_queue.len(),
            1,
            "child ToolApproval must queue in Pager even when root is AlwaysApprove"
        );
    }

    #[test]
    fn behavior_availability_enforces_monotonic_revisions_and_survives_behavior_changed() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        let locked_rev5 = grow_runtime::presets::build_behavior_availability(
            5,
            tools::types::BehaviorId::Plan,
            true,
        );
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::BehaviorAvailabilityChanged(locked_rev5),
            ),
            &mut app,
        ));
        assert!(
            app.agents[&id]
                .behavior_unavailable_reason(tools::types::BehaviorId::Goal)
                .is_some()
        );
        assert!(
            app.agents[&id]
                .behavior_unavailable_reason(tools::types::BehaviorId::Normal)
                .is_some()
        );

        // Stale older projection (revision 3) MUST be ignored.
        let stale_rev3 = grow_runtime::presets::build_behavior_availability(
            3,
            tools::types::BehaviorId::Plan,
            false,
        );
        assert!(!handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::BehaviorAvailabilityChanged(stale_rev3),
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id]
                .session
                .tracker
                .behavior_availability()
                .unwrap()
                .revision,
            5
        );
        assert!(
            app.agents[&id]
                .behavior_unavailable_reason(tools::types::BehaviorId::Goal)
                .is_some()
        );

        // BehaviorChanged MUST NOT reset revision 5 availability to all-available rev 0.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::BehaviorChanged {
                    session_id: sid.0.to_string(),
                    behavior: tools::types::BehaviorId::Normal,
                },
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id]
                .session
                .tracker
                .behavior_availability()
                .unwrap()
                .revision,
            5
        );
        assert!(
            app.agents[&id]
                .behavior_unavailable_reason(tools::types::BehaviorId::Goal)
                .is_some()
        );

        // Newer projection (revision 6) unlocks Normal & Goal.
        let unlocked_rev6 = grow_runtime::presets::build_behavior_availability(
            6,
            tools::types::BehaviorId::Normal,
            false,
        );
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::BehaviorAvailabilityChanged(unlocked_rev6),
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id]
                .session
                .tracker
                .behavior_availability()
                .unwrap()
                .revision,
            6
        );
        assert!(
            app.agents[&id]
                .behavior_unavailable_reason(tools::types::BehaviorId::Goal)
                .is_none()
        );
    }

    #[test]
    fn persistent_subagent_converges_on_turn_completed_idle_and_resumes_on_next_turn() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        let idle_info = SubagentInfo::from_runtime_entry(&grow_runtime::events::SubagentEntry {
            conversation_id: "conv_snap_idle".into(),
            parent_id: Some("main".into()),
            profile_id: "agent:coder".into(),
            lifecycle: "idle".into(),
            phase: Some("Idle".into()),
            worktree_path: None,
            active_headline: None,
            description: None,
            initial_prompt: None,
            model: None,
            effort: None,
            task_board_rev: None,
            todos: Vec::new(),
        });
        assert!(idle_info.finished);
        assert_eq!(idle_info.status.as_deref(), Some("completed"));

        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "conv_child_1".into(),
                    turn_id: "t1".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        ));
        assert!(!app.agents[&id].session.subagent_sessions["conv_child_1"].finished);

        let before_subagent_blocks = app.agents[&id]
            .scrollback
            .iter_entries()
            .filter(|(_, e)| matches!(e.block, RenderBlock::Subagent(_)))
            .count();

        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "conv_child_1".into(),
                    turn_id: "t1".into(),
                    prompt_id: None,
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        ));
        let info = &app.agents[&id].session.subagent_sessions["conv_child_1"];
        assert!(info.finished);
        assert_eq!(info.status.as_deref(), Some("completed"));
        assert_eq!(info.activity_label, None);

        // Subsequent `idle` and `closed` phase notifications must not emit duplicate completion blocks.
        for lifecycle in ["idle", "closed"] {
            assert!(handle_runtime_event(
                RuntimeEventEnvelope::session(
                    sid.0.to_string(),
                    RuntimeEvent::ConversationPhaseChanged {
                        conversation_id: "conv_child_1".into(),
                        lifecycle: lifecycle.into(),
                        phase: "Idle".into(),
                    },
                ),
                &mut app,
            ));
        }
        let after_subagent_blocks = app.agents[&id]
            .scrollback
            .iter_entries()
            .filter(|(_, e)| matches!(e.block, RenderBlock::Subagent(_)))
            .count();
        assert_eq!(after_subagent_blocks, before_subagent_blocks + 1);

        // Resuming the persistent subagent transitions it cleanly back to running.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "conv_child_1".into(),
                    turn_id: "t2".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        ));
        let resumed = &app.agents[&id].session.subagent_sessions["conv_child_1"];
        assert!(!resumed.finished);
        assert_eq!(resumed.status, None);
        assert_eq!(resumed.turns, Some(2));
    }

    #[test]
    fn discovery_receipts_match_live_updates_and_history() {
        use crate::scrollback::blocks::ToolCallBlock;
        use crate::scrollback::state::ScrollbackState;
        use crate::transcript_projection::TranscriptProjection;
        use grow_runtime::{TranscriptMessage, TranscriptToolCall};

        fn rows(state: &ScrollbackState) -> Vec<String> {
            state
                .iter_entries()
                .filter_map(|(_, entry)| match &entry.block {
                    RenderBlock::ToolCall(tool @ ToolCallBlock::IntegrationSearch(block)) => {
                        assert_eq!(
                            tool.verb_group_kind(),
                            Some(crate::scrollback::blocks::tool::VerbGroupKind::ToolActivation)
                        );
                        assert_eq!(block.label(), "Tool activation");
                        assert!(block.selection);
                        assert_eq!(block.summary(), "2 activated");
                        Some(block.copy_text())
                    }
                    RenderBlock::ToolCall(ToolCallBlock::Other(block))
                        if block.is_system_action() =>
                    {
                        assert_eq!(block.name, "Search skills: docs/ · notes");
                        assert_eq!(block.summary, "1 of 5 results");
                        Some(block.summary.clone())
                    }
                    _ => None,
                })
                .collect()
        }

        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();
        let names = json!(["mcp__docs__open", "mcp__docs__save"]);
        let mut calls = Vec::new();
        for (name, arguments, receipt) in [
            (
                "search_tools",
                json!({"names": names}),
                json!({
                    "tools": [
                        {"name":"mcp__docs__open","group":"mcp:docs","description":"Open"},
                        {"name":"mcp__docs__save","group":"mcp:docs","description":"Save"}
                    ],
                    "totalMatched": 2, "admitted": names
                }),
            ),
            (
                "search_skills",
                json!({"query":"notes","prefix":"docs/"}),
                json!({
                    "matches":[{"id":"docs/notes","name":"notes","description":"Write notes"}],
                    "totalMatched": 5
                }),
            ),
        ] {
            assert!(handle_runtime_event(
                RuntimeEventEnvelope::session(
                    sid.0.to_string(),
                    RuntimeEvent::ToolCallState {
                        conversation_id: "main".into(),
                        turn_id: "t1".into(),
                        call_id: name.into(),
                        call_ref: name.into(),
                        tool_name: name.into(),
                        status: ToolCallLifecycle::Completed,
                        raw_input: Some(arguments.clone()),
                        raw_output: Some(receipt.clone()),
                        output_text: None,
                        diff_preview: None,
                        schedule: None,
                        is_error: false,
                    }
                ),
                &mut app,
            ));
            calls.push(TranscriptToolCall {
                call_id: name.into(),
                name: name.into(),
                arguments,
                result_text: Some(receipt.to_string()),
                is_error: false,
            });
        }
        let live = rows(&app.agents[&id].scrollback);
        assert_eq!(live.len(), 2);
        assert!(live[0].contains("mcp__docs__save"));
        let replay = TranscriptProjection::from_messages(&[TranscriptMessage {
            index: 0,
            role: "assistant".into(),
            text: String::new(),
            reasoning: None,
            images_count: 0,
            tool_calls: calls,
            synthetic: false,
            created_at: None,
        }]);
        assert_eq!(live, rows(&replay.scrollback));
    }

    #[test]
    fn edit_tool_call_state_extracts_structured_diff_hunks_cleanly() {
        use tools::types::output::{
            SearchReplaceEditContextInformation, SearchReplaceEditDetail,
            SearchReplaceEditsApplied, SearchReplaceOutput, ToolOutput,
        };

        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        let structured = serde_json::to_value(ToolOutput::SearchReplace(
            SearchReplaceOutput::EditsApplied(SearchReplaceEditsApplied {
                old_string: "old_line".into(),
                new_string: "new_line".into(),
                tool_output_for_prompt: "Applied 1 edit".into(),
                tool_output_for_prompt_concise: None,
                absolute_path: "/tmp/src/main.rs".into(),
                edits: SearchReplaceEditContextInformation {
                    details: vec![SearchReplaceEditDetail {
                        old_string: "old_line".into(),
                        new_string: "new_line".into(),
                        old_line: 10,
                        new_line: 10,
                        context_before: String::new(),
                        context_after: String::new(),
                        line_prefix: String::new(),
                    }],
                },
                patch: None,
                unicode_normalized: false,
            }),
        ))
        .unwrap();

        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t1".into(),
                    call_id: "call-edit-1".into(),
                    call_ref: "call-edit-1".into(),
                    tool_name: "search_replace".into(),
                    status: grow_runtime::events::ToolCallLifecycle::Completed,
                    raw_input: Some(json!({"file_path": "src/main.rs"})),
                    raw_output: Some(structured),
                    output_text: Some("Applied 1 edit".into()),
                    diff_preview: None,
                    schedule: None,
                    is_error: false,
                },
            ),
            &mut app,
        ));

        let edit_block = app.agents[&id]
            .scrollback
            .iter_entries()
            .find_map(|(_, e)| match &e.block {
                RenderBlock::ToolCall(crate::scrollback::blocks::ToolCallBlock::Edit(b)) => Some(b),
                _ => None,
            })
            .expect("EditToolCallBlock must be rendered");
        assert_eq!(edit_block.path, "src/main.rs");
        assert_eq!(edit_block.hunks.len(), 1);
    }

    #[test]
    fn non_bypassable_approval_prompts_in_always_approve_and_child_omits_root_escalations() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();
        app.agents.get_mut(&id).unwrap().session.permission_mode =
            grow_runtime::PermissionMode::AlwaysApprove;

        // 1. Main non_bypassable approval (e.g., explicit rules.ask or protectedEdit) MUST queue in AlwaysApprove!
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                    interaction_id: "int-nb-1".into(),
                    conversation_id: "main".into(),
                    call_id: "call-nb-1".into(),
                    tool_name: "run_terminal_command".into(),
                    arguments: json!({"command": "touch ASK_RULE_TEST"}),
                    reason: "matched ask rule 'Bash(touch *)'".into(),
                    diff_preview: None,
                    expires_at: None,
                    non_bypassable: true,
                }),
            ),
            &mut app,
        ));
        assert_eq!(app.agents[&id].permission_queue.len(), 1);

        // 2. Child ToolApproval MUST omit ALLOW_EDITS_SESSION_OPTION_ID and ENABLE_ALWAYS_APPROVE_OPTION_ID.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                    interaction_id: "int-child-2".into(),
                    conversation_id: "conv_child_2".into(),
                    call_id: "call-child-2".into(),
                    tool_name: "write_file".into(),
                    arguments: json!({"file_path": "a.py", "content": "x = 1"}),
                    reason: "Approve child write".into(),
                    diff_preview: None,
                    expires_at: None,
                    non_bypassable: false,
                }),
            ),
            &mut app,
        ));
        let child_req = app.agents[&id].permission_queue.back().unwrap();
        let option_ids: Vec<&str> = child_req
            .request
            .request
            .options
            .iter()
            .map(|o| o.option_id.0.as_ref())
            .collect();
        assert!(!option_ids.contains(&grow_runtime::permission::ALLOW_EDITS_SESSION_OPTION_ID));
        assert!(!option_ids.contains(&grow_runtime::permission::ENABLE_ALWAYS_APPROVE_OPTION_ID));

        // 2b. Hazardous or unparsed shell prompts in Ask mode omit "allow-always", benign shell
        //     prompts keep "allow-always", hazardous child shell prompts omit both "allow-always"
        //     and root AlwaysApprove escalation, and map_permission_response_to_resolution never
        //     falls back to bare unrestricted shell allow or "bash(*)".
        app.agents.get_mut(&id).unwrap().session.permission_mode = grow_runtime::PermissionMode::Ask;
        // Positive control: benign shell command still offers "allow-always" with highlights.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                    interaction_id: "int-ok-shell".into(),
                    conversation_id: "main".into(),
                    call_id: "call-ok-shell".into(),
                    tool_name: "run_terminal_command".into(),
                    arguments: json!({"command": "cargo test --lib"}),
                    reason: "Approve cargo test".into(),
                    diff_preview: None,
                    expires_at: None,
                    non_bypassable: false,
                }),
            ),
            &mut app,
        ));
        let ok_req = app.agents[&id].permission_queue.back().unwrap();
        let ok_ids: Vec<&str> = ok_req
            .request
            .request
            .options
            .iter()
            .map(|o| o.option_id.0.as_ref())
            .collect();
        assert!(ok_ids.contains(&"allow-always"));
        assert!(ok_req.bash_highlights.is_some());

        for (iid, cmd) in [
            ("int-haz-1", "find . -exec shasum -a 256 {} \\;"),
            ("int-haz-2", "timeout 5 find . -exec shasum -a 256 {} \\;"),
            ("int-haz-3", "(echo hello)"),
            ("int-haz-4", "''"),
        ] {
            assert!(handle_runtime_event(
                RuntimeEventEnvelope::session(
                    sid.0.to_string(),
                    RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                        interaction_id: iid.into(),
                        conversation_id: "main".into(),
                        call_id: format!("call-{iid}"),
                        tool_name: "run_terminal_command".into(),
                        arguments: json!({"command": cmd}),
                        reason: "hazard or unparsed shell".into(),
                        diff_preview: None,
                        expires_at: None,
                        non_bypassable: false,
                    }),
                ),
                &mut app,
            ));
            let req = app.agents[&id].permission_queue.back().unwrap();
            let ids: Vec<&str> = req
                .request
                .request
                .options
                .iter()
                .map(|o| o.option_id.0.as_ref())
                .collect();
            assert!(
                !ids.contains(&"allow-always"),
                "shell command '{cmd}' must not offer allow-always prefix option"
            );
            assert!(
                ids.contains(&grow_runtime::permission::ENABLE_ALWAYS_APPROVE_OPTION_ID),
                "root non-bypassable=false prompt should still offer AlwaysApprove escalation"
            );
            assert!(req.bash_highlights.is_none());
        }
        // Hazardous child shell prompt omits BOTH allow-always and AlwaysApprove escalation.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::InteractionRequested(InteractionPrompt::ToolApproval {
                    interaction_id: "int-child-haz".into(),
                    conversation_id: "conv_child_haz".into(),
                    call_id: "call-child-haz".into(),
                    tool_name: "run_terminal_command".into(),
                    arguments: json!({"command": "find . -exec shasum -a 256 {} \\;"}),
                    reason: "find action '-exec' mutates or executes commands".into(),
                    diff_preview: None,
                    expires_at: None,
                    non_bypassable: false,
                }),
            ),
            &mut app,
        ));
        let child_haz_req = app.agents[&id].permission_queue.back().unwrap();
        let child_haz_ids: Vec<&str> = child_haz_req
            .request
            .request
            .options
            .iter()
            .map(|o| o.option_id.0.as_ref())
            .collect();
        assert!(!child_haz_ids.contains(&"allow-always"));
        assert!(!child_haz_ids.contains(&grow_runtime::permission::ENABLE_ALWAYS_APPROVE_OPTION_ID));
        assert!(child_haz_req.bash_highlights.is_none());

        let no_terms_resp = event_model::RequestPermissionResponse::new(
            event_model::RequestPermissionOutcome::Selected(
                event_model::SelectedPermissionOutcome::new("allow-always"),
            ),
        );
        let empty_terms_resp = event_model::RequestPermissionResponse::new(
            event_model::RequestPermissionOutcome::Selected(
                event_model::SelectedPermissionOutcome::new("allow-always"),
            ),
        )
        .meta(
            serde_json::to_value(grow_runtime::permission::BashCommandSelectedTerms {
                command_parts: vec![],
            })
            .unwrap()
            .as_object()
            .unwrap()
            .clone(),
        );
        let blank_word_terms_resp = event_model::RequestPermissionResponse::new(
            event_model::RequestPermissionOutcome::Selected(
                event_model::SelectedPermissionOutcome::new("allow-always"),
            ),
        )
        .meta(
            serde_json::to_value(grow_runtime::permission::BashCommandSelectedTerms {
                command_parts: vec!["".into()],
            })
            .unwrap()
            .as_object()
            .unwrap()
            .clone(),
        );
        for shell_tool in [
            "bash",
            "run_terminal_command",
            "run_terminal_cmd",
            "Grow:bash",
        ] {
            for resp in [&no_terms_resp, &empty_terms_resp, &blank_word_terms_resp] {
                assert!(matches!(
                    map_permission_response_to_resolution(shell_tool, Ok(resp.clone())),
                    InteractionResolution::ToolApproval {
                        approved: true,
                        remember_rule: None,
                        ..
                    }
                ));
            }
        }

        // 3. PermissionModeChanged updates Pager's live permission_mode.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::PermissionModeChanged {
                    session_id: sid.0.to_string(),
                    mode: grow_runtime::PermissionMode::Ask,
                },
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id].session.permission_mode,
            grow_runtime::PermissionMode::Ask
        );

        // 4. Snapshot hydration preserves `current_effort` on agent.session.models.
        let mut model_state = grow_runtime::types::SessionModelState::new("test/m", Vec::new());
        model_state.current_effort = Some(tool_types::ReasoningEffort::High);
        let mut snap = grow_runtime::SessionRuntimeSnapshot {
            session_id: sid.0.to_string(),
            title: "Test".into(),
            manual_title: false,
            cwd: PathBuf::from("/tmp"),
            worktree_path: None,
            behavior: tools::types::BehaviorId::Normal,
            behavior_availability: None,
            permission_mode: grow_runtime::PermissionMode::AlwaysApprove,
            agent_name: "grow".into(),
            model_state,
            context: grow_runtime::types::ContextInfo::default(),
            usage: grow_runtime::types::PromptUsage::default(),
            active_headline: None,
            task_board_rev: None,
            todos: Vec::new(),
            goal: None,
            draft_queue: Vec::new(),
            scheduled_tasks: Vec::new(),
            background_tasks: Vec::new(),
            subagents: Vec::new(),
            available_tools: Vec::new(),
            safe_points: Vec::new(),
            history: grow_runtime::HistoryMeta::default(),
        };
        apply_snapshot_to_agent(app.agents.get_mut(&id).unwrap(), &snap, false);
        assert_eq!(
            app.agents[&id].session.models.reasoning_effort,
            Some(tool_types::ReasoningEffort::High)
        );
        assert_eq!(
            app.agents[&id].session.permission_mode,
            grow_runtime::PermissionMode::AlwaysApprove
        );
        snap.model_state.current_effort = None;
        apply_snapshot_to_agent(app.agents.get_mut(&id).unwrap(), &snap, false);
        assert_eq!(app.agents[&id].session.models.reasoning_effort, None);

        // 5. Hashline and `write` tools classify accurately and show edit approval options.
        assert_eq!(infer_tool_kind("write"), event_model::ToolKind::Edit);
        assert_eq!(infer_tool_kind("GrowHashline:hashline_read"), event_model::ToolKind::Read);
        assert_eq!(infer_tool_kind("GrowHashline:hashline_edit"), event_model::ToolKind::Edit);
        assert_eq!(infer_tool_kind("GrowHashline:hashline_grep"), event_model::ToolKind::Search);
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let pv = build_tool_approval_view(
            &app.agents[&id],
            "int-hl-1",
            "main",
            "call-hl-1",
            "GrowHashline:hashline_edit",
            &json!({"file_path": "lib.rs"}),
            "Approve edit",
            None,
            false,
            tx,
        );
        let hl_opts: Vec<&str> = pv
            .request
            .request
            .options
            .iter()
            .map(|o| o.option_id.0.as_ref())
            .collect();
        assert!(hl_opts.contains(&grow_runtime::permission::ALLOW_EDITS_SESSION_OPTION_ID));
    }

    #[test]
    fn subagent_updated_upgrades_placeholder_title_agent_model_and_injects_delegated_prompt_once() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();
        app.agents
            .get_mut(&id)
            .unwrap()
            .session
            .apply_agent_name(Some("grow".into()));

        // 1. Live turn events arrive before SubagentUpdated -> creates placeholder & enters running state.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "conv_live_1".into(),
                    turn_id: "t-sub-1".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        ));
        {
            let child = app.agents[&id]
                .subagent_views
                .get("conv_live_1")
                .expect("child view created");
            assert!(
                child.session.state.is_turn_running(),
                "TurnStarted must activate the child view without watchdog heartbeats"
            );
        }
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "conv_live_1".into(),
                    turn_id: "t-sub-1".into(),
                    request_ref: None,
                    attempt: None,
                    delta: "我会先查看仓库结构。".into(),
                },
            ),
            &mut app,
        ));

        // 2. Authoritative SubagentUpdated arrives -> upgrades placeholder metadata + parent card + prepends delegated prompt!
        let entry = grow_runtime::events::SubagentEntry {
            conversation_id: "conv_live_1".into(),
            parent_id: Some("main".into()),
            profile_id: "software-engineering/software-architect".into(),
            lifecycle: "active".into(),
            phase: Some("thinking".into()),
            worktree_path: None,
            active_headline: None,
            description: Some("排查 Antigravity 用量同步失败".into()),
            initial_prompt: Some("你负责只读检查仓库代码并追踪同步入口。".into()),
            model: Some("deepseek/deepseek-flash".into()),
            effort: None,
            task_board_rev: None,
            todos: Vec::new(),
        };
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(entry.clone()),
            ),
            &mut app,
        ));

        let info = &app.agents[&id].session.subagent_sessions["conv_live_1"];
        assert_eq!(
            info.subagent_type.as_ref(),
            "software-engineering/software-architect"
        );
        assert_eq!(info.description.as_ref(), "排查 Antigravity 用量同步失败");
        assert_eq!(info.model.as_deref(), Some("deepseek/deepseek-flash"));
        assert_eq!(
            app.agents[&id].subagent_views["conv_live_1"]
                .session
                .agent_name(),
            Some("software-engineering/software-architect")
        );

        let sb_entry = app.agents[&id]
            .scrollback
            .get_by_id(info.scrollback_entry_id.unwrap())
            .unwrap();
        match &sb_entry.block {
            RenderBlock::Subagent(b) => {
                assert_eq!(b.description, "排查 Antigravity 用量同步失败");
                assert_eq!(b.subagent_type, "software-engineering/software-architect");
                assert_eq!(b.model.as_deref(), Some("deepseek/deepseek-flash"));
            }
            other => panic!("expected Subagent block, got {other:?}"),
        }

        // Delegated prompt was prepended at index 0 before the streamed assistant block.
        let child_sb = &app.agents[&id].subagent_views["conv_live_1"].scrollback;
        assert!(child_sb.len() >= 2);
        match &child_sb.entry(0).unwrap().block {
            RenderBlock::UserPrompt(u) => {
                assert_eq!(u.delegated_from.as_deref(), Some("main"));
                assert_eq!(
                    u.delegated_agent.as_deref(),
                    Some("software-engineering/software-architect")
                );
                assert_eq!(u.text, "你负责只读检查仓库代码并追踪同步入口。");
            }
            other => panic!("expected delegated UserPrompt at index 0, got {other:?}"),
        }

        // Re-delivering SubagentUpdated must NOT duplicate the delegated prompt block.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(sid.0.to_string(), RuntimeEvent::SubagentUpdated(entry)),
            &mut app,
        ));
        let delegated_count = app.agents[&id].subagent_views["conv_live_1"]
            .scrollback
            .iter_entries()
            .filter(|(_, e)| matches!(&e.block, RenderBlock::UserPrompt(u) if u.delegated_from.is_some()))
            .count();
        assert_eq!(delegated_count, 1);
    }

    #[test]
    fn user_prompt_accepted_interjection_renders_without_cancelling_pending_tools() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Start a foreground turn with an active `conversation_observe` tool call.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "main".into(),
                    turn_id: "t-orch-1".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        ));
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t-orch-1".into(),
                    call_id: "call-obs-1".into(),
                    call_ref: "call-obs-1".into(),
                    tool_name: "conversation_observe".into(),
                    status: ToolCallLifecycle::Running,
                    raw_input: Some(json!({"conversationIds": ["conv_1"], "wait": true})),
                    raw_output: None,
                    output_text: None,
                    diff_preview: None,
                    schedule: None,
                    is_error: false,
                },
            ),
            &mut app,
        ));
        assert!(
            app.agents[&id]
                .session
                .tracker
                .has_active_tool("call-obs-1"),
            "suppressed conversation_observe must remain tracked as an active wait"
        );
        assert!(
            app.agents[&id]
                .session
                .tracker
                .pending_tool_entry_id("call-obs-1")
                .is_none(),
            "conversation_observe must not render as a generic Run tool row in scrollback"
        );
        assert!(matches!(
            app.agents[&id].resolve_turn_activity(),
            Some(crate::stream::tracker::TurnActivity::Waiting(
                crate::stream::tracker::WaitingReason::ConversationObserve { waits: true, .. }
            ))
        ));

        // Mid-turn steer interjection arrives: must render UserPromptBlock::interjection AND keep wait active!
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::UserPromptAccepted {
                    conversation_id: "main".into(),
                    message_id: Some("steer-1".into()),
                    text: "先聚焦日志路径".into(),
                    is_interjection: true,
                },
            ),
            &mut app,
        ));
        assert!(
            app.agents[&id]
                .session
                .tracker
                .has_active_tool("call-obs-1"),
            "mid-turn interjection must not cancel/drain in-flight conversation_observe wait"
        );
        let interjections: Vec<_> = app.agents[&id]
            .scrollback
            .iter_entries()
            .filter_map(|(_, e)| match &e.block {
                RenderBlock::UserPrompt(u) if u.is_interjection => Some(u.text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(interjections, vec!["先聚焦日志路径"]);

        // Duplicate delivery with same message_id is ignored.
        assert!(!handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::UserPromptAccepted {
                    conversation_id: "main".into(),
                    message_id: Some("steer-1".into()),
                    text: "先聚焦日志路径".into(),
                    is_interjection: true,
                },
            ),
            &mut app,
        ));
    }

    #[test]
    fn tool_call_state_correlates_on_call_ref_and_projects_async_react_backgrounded_and_cancelled()
    {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Distinct model call_id (`call_model_1`) vs Solaris durable call_ref (`call:req1:0`).
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t-async-1".into(),
                    call_id: "call_model_1".into(),
                    call_ref: "call:req1:0".into(),
                    tool_name: "bash".into(),
                    status: ToolCallLifecycle::Backgrounded,
                    raw_input: Some(json!({ "command": "cargo test --workspace" })),
                    raw_output: None,
                    output_text: None,
                    diff_preview: None,
                    schedule: Some(grow_runtime::ToolCallSchedule {
                        batch_ref: "req1".into(),
                        ack: Some("running".into()),
                        delivered: false,
                    }),
                    is_error: false,
                },
            ),
            &mut app,
        ));
        assert!(
            app.agents[&id]
                .session
                .tracker
                .has_active_tool("call:req1:0"),
            "live tool tracker must key on durable call_ref so ToolProgress and ToolApproval correlate"
        );

        // Progress keyed on `call:req1:0` attaches cleanly to the same active tool.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolProgress {
                    conversation_id: "main".into(),
                    turn_id: "t-async-1".into(),
                    call_id: "call:req1:0".into(),
                    tool_name: "bash".into(),
                    message: "running 12 tests".into(),
                },
            ),
            &mut app,
        ));
        assert!(
            app.agents[&id]
                .session
                .tracker
                .has_active_tool("call:req1:0")
        );

        // Transitioning to Cancelled (`not-executed`) settles cleanly on the same row.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t-async-1".into(),
                    call_id: "call_model_1".into(),
                    call_ref: "call:req1:0".into(),
                    tool_name: "bash".into(),
                    status: ToolCallLifecycle::Cancelled,
                    raw_input: Some(json!({ "command": "cargo test --workspace" })),
                    raw_output: None,
                    output_text: None,
                    diff_preview: None,
                    schedule: Some(grow_runtime::ToolCallSchedule {
                        batch_ref: "req1".into(),
                        ack: Some("running".into()),
                        delivered: true,
                    }),
                    is_error: false,
                },
            ),
            &mut app,
        ));
        assert!(
            !app.agents[&id]
                .session
                .tracker
                .has_active_tool("call:req1:0")
        );
        let exec = app.agents[&id]
            .scrollback
            .iter_entries()
            .find_map(|(_, e)| match &e.block {
                RenderBlock::ToolCall(crate::scrollback::blocks::ToolCallBlock::Execute(b)) => {
                    Some(b)
                }
                _ => None,
            })
            .expect("ExecuteToolCallBlock present");
        assert_eq!(exec.error.as_deref(), Some("Cancelled"));
    }

    #[test]
    fn turn_failed_detail_avoids_code_duplication_and_surfaces_structured_reason() {
        assert_eq!(
            format_turn_failed_detail("transport", "transport"),
            "[transport] Upstream connection interrupted"
        );
        assert_eq!(
            format_turn_failed_detail("transport", ""),
            "[transport] Upstream connection interrupted"
        );
        assert_eq!(
            format_turn_failed_detail("transport", "stream-read-exception, 5969ms"),
            "[transport] stream-read-exception, 5969ms"
        );
        assert_eq!(
            format_turn_failed_detail("context-overflow", "context-overflow"),
            "[context-overflow] Request exceeded model context window"
        );
        assert_eq!(
            format_turn_failed_detail("invalid-stream", "invalid-stream"),
            "[invalid-stream] Upstream returned an invalid model stream"
        );
        assert_eq!(
            format_turn_failed_detail("invalid-stream", "conflicting-tool-identity"),
            "[invalid-stream] conflicting-tool-identity"
        );
        assert_eq!(
            format_turn_failed_detail("model-error", "model-error"),
            "[model-error] Model provider returned an error"
        );
        assert_eq!(
            format_turn_failed_detail("model-error", "refusal"),
            "[model-error] refusal"
        );
        assert_eq!(
            format_turn_failed_detail(
                "model-error",
                "invalid_request — This content was flagged for possible cybersecurity risk."
            ),
            "[model-error] invalid_request — This content was flagged for possible cybersecurity risk."
        );
        assert_eq!(
            format_turn_failed_detail(
                "invalid-request",
                "HTTP 400, invalid_request_error, invalid_schema — Invalid schema for tool foo"
            ),
            "[invalid-request] HTTP 400, invalid_request_error, invalid_schema — Invalid schema for tool foo"
        );
        assert_eq!(
            format_turn_failed_detail("model-auth", "model-auth"),
            "[model-auth] Model provider authentication failed"
        );
        assert_eq!(
            format_turn_failed_detail("custom-error", "custom-error"),
            "[custom-error]"
        );
    }

    #[test]
    fn attempt_retry_reason_strips_verbose_upstream_message_tail() {
        let verbose_detail = format!(
            "http-response-5xx, HTTP 502, 420ms — {}",
            "upstream gateway returned an HTML error page ".repeat(10)
        );
        assert_eq!(
            format_attempt_retry_reason("transport", Some(&verbose_detail)),
            "http-response-5xx, HTTP 502"
        );
        assert_eq!(
            format_attempt_retry_reason(
                "transport",
                Some("stream-read-exception — connection reset by peer")
            ),
            "stream-read-exception"
        );
        assert_eq!(
            format_attempt_retry_reason("rate-limit", Some("HTTP 429 — RPM quota exhausted")),
            "rate-limit"
        );
    }

    #[test]
    fn cross_conversation_targets_use_title_and_refresh_on_late_sideband_title() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Two sibling `software-engineering/software-architect` conversations:
        // #1 already has a semantic title; #2 has no title yet (sideband pending).
        let arch1 = grow_runtime::SubagentEntry {
            conversation_id: "conv_arch_1".into(),
            parent_id: Some("main".into()),
            profile_id: "software-engineering/software-architect".into(),
            lifecycle: "active".into(),
            phase: Some("Thinking".into()),
            worktree_path: None,
            active_headline: None,
            description: Some("核对 OpenSpec 规格和实现状态".into()),
            initial_prompt: None,
            model: Some("deepseek/deepseek-flash".into()),
            effort: None,
            task_board_rev: None,
            todos: Vec::new(),
        };
        let arch2_initial = grow_runtime::SubagentEntry {
            conversation_id: "conv_arch_2".into(),
            parent_id: Some("main".into()),
            profile_id: "software-engineering/software-architect".into(),
            lifecycle: "active".into(),
            phase: Some("Thinking".into()),
            worktree_path: None,
            active_headline: None,
            description: None,
            initial_prompt: None,
            model: Some("magpie/glm-5.4".into()),
            effort: None,
            task_board_rev: None,
            todos: Vec::new(),
        };
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(sid.0.to_string(), RuntimeEvent::SubagentUpdated(arch1)),
            &mut app,
        ));
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(arch2_initial),
            ),
            &mut app,
        ));

        // Parent sends messages to both sibling architects.
        for (call_ref, target_id, content) in [
            ("call:send1", "conv_arch_1", "请主查 U03"),
            ("call:send2", "conv_arch_2", "请主查 L02"),
        ] {
            assert!(handle_runtime_event(
                RuntimeEventEnvelope::session(
                    sid.0.to_string(),
                    RuntimeEvent::ToolCallState {
                        conversation_id: "main".into(),
                        turn_id: "t1".into(),
                        call_id: call_ref.into(),
                        call_ref: call_ref.into(),
                        tool_name: "conversation_send".into(),
                        status: ToolCallLifecycle::Completed,
                        raw_input: Some(json!({
                            "targetId": target_id,
                            "content": content,
                        })),
                        raw_output: Some(json!({"status": "sent"})),
                        output_text: None,
                        diff_preview: None,
                        schedule: None,
                        is_error: false,
                    },
                ),
                &mut app,
            ));
        }

        let send_names = |app: &AppView| -> Vec<String> {
            app.agents[&id]
                .scrollback
                .iter_entries()
                .filter_map(|(_, e)| match &e.block {
                    RenderBlock::ToolCall(crate::scrollback::blocks::ToolCallBlock::Other(b))
                        if b.name.starts_with("Send to conversation → ") =>
                    {
                        Some(b.name.clone())
                    }
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            send_names(&app),
            vec![
                "Send to conversation → 核对 OpenSpec 规格和实现状态".to_owned(),
                "Send to conversation → software-architect (arch_2)".to_owned(),
            ]
        );

        // Late-arriving sideband title for arch2 must update the existing scrollback row in place!
        let arch2_titled = grow_runtime::SubagentEntry {
            conversation_id: "conv_arch_2".into(),
            parent_id: Some("main".into()),
            profile_id: "software-engineering/software-architect".into(),
            lifecycle: "active".into(),
            phase: Some("Thinking".into()),
            worktree_path: None,
            active_headline: None,
            description: Some("核对 OpenSpec 优先级和实施边界".into()),
            initial_prompt: None,
            model: Some("magpie/glm-5.4".into()),
            effort: None,
            task_board_rev: None,
            todos: Vec::new(),
        };
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(arch2_titled),
            ),
            &mut app,
        ));
        assert_eq!(
            send_names(&app),
            vec![
                "Send to conversation → 核对 OpenSpec 规格和实现状态".to_owned(),
                "Send to conversation → 核对 OpenSpec 优先级和实施边界".to_owned(),
            ]
        );

        // `conversation_observe` wait subject also uses the title without role-prefix truncation!
        assert_eq!(
            app.agents[&id].lookup_conversation_subject("conv_arch_1").as_deref(),
            Some("核对 OpenSpec 规格和实现状态")
        );
    }

    #[test]
    fn model_state_from_runtime_config_matches_from_resolved_metadata() {
        let raw: toml::Value = toml::from_str(
            r#"
[models]
default = "magpie/grok-4.7-fast"

[provider.magpie]
api_backend = "responses"

[provider.magpie.options]
base_url = "http://127.0.0.1:3425/v1"

[provider.magpie.models."grok-4.7-fast"]
name = "Grok 4.7 Fast"
model = "grok/grok-4.7-build-fast@500k"
context_window = 500000

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "low"
label = "Low"

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "high"
label = "High"
default = true

[[provider.magpie.models."grok-4.7-fast".reasoning_efforts]]
value = "xhigh"
label = "X-High"
"#,
        )
        .unwrap();
        let cfg = grow_runtime::RuntimeConfig::from_toml(raw, None).unwrap();
        let state = model_state_from_runtime_config(&cfg);
        let grok_id = ModelId::new("magpie/grok-4.7-fast");
        let info = state
            .available
            .get(&grok_id)
            .expect("grok model present in bootstrap catalog");
        assert_eq!(info.description, None);
        assert_eq!(info.provider_id.as_deref(), Some("magpie"));
        assert_eq!(
            info.protocol,
            Some(grow_runtime::ProviderProtocol::OpenaiResponses)
        );
        assert_eq!(info.context_window, Some(500_000));
        assert_eq!(state.get_context_window(), Some(500_000));
        assert_eq!(info.reasoning_efforts.len(), 3);
        assert_eq!(
            state
                .reasoning_effort_options_for(&grok_id)
                .into_iter()
                .map(|opt| opt.effort)
                .collect::<Vec<_>>(),
            vec![
                grow_runtime::ReasoningEffort::Low,
                grow_runtime::ReasoningEffort::High,
                grow_runtime::ReasoningEffort::Xhigh,
            ]
        );
    }

    #[test]
    fn child_phase_completion_emits_single_parent_delivery_footer_and_survives_subagent_race() {
        use crate::scrollback::blocks::SessionEvent;

        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Spawn child and simulate spawn-time `idle` before Turn 1 starts: must NOT push Worked for 0.0s.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(SubagentEntry {
                    conversation_id: "conv_worker".into(),
                    parent_id: Some("main".into()),
                    profile_id: "coder".into(),
                    lifecycle: "idle".into(),
                    phase: Some("Idle".into()),
                    worktree_path: None,
                    active_headline: None,
                    description: Some("Verify record constructor".into()),
                    initial_prompt: Some("Check record constructor".into()),
                    model: None,
                    effort: None,
                    task_board_rev: None,
                    todos: Vec::new(),
                }),
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ConversationPhaseChanged {
                    conversation_id: "conv_worker".into(),
                    lifecycle: "idle".into(),
                    phase: "Idle".into(),
                },
            ),
            &mut app,
        );
        let pre_turn_markers = app.agents[&id].subagent_views["conv_worker"]
            .scrollback
            .iter_entries()
            .filter(|(_, e)| {
                matches!(
                    &e.block,
                    RenderBlock::SessionEvent(b) if matches!(b.event, SessionEvent::TurnCompleted { .. })
                )
            })
            .count();
        assert_eq!(pre_turn_markers, 0, "spawn-time idle must never emit Worked for");

        // Phase 1 runs, then `SubagentUpdated(idle)` races AHEAD of `TurnCompleted` + `ConversationPhaseChanged(idle)`.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "conv_worker".into(),
                    turn_id: "t1".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        );
        // Backdate child turn start to verify honest non-zero duration (never 0.0s).
        app.agents
            .get_mut(&id)
            .unwrap()
            .subagent_views
            .get_mut("conv_worker")
            .unwrap()
            .session
            .turn_started_at = Some(Instant::now() - Duration::from_secs(644));
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(SubagentEntry {
                    conversation_id: "conv_worker".into(),
                    parent_id: Some("main".into()),
                    profile_id: "coder".into(),
                    lifecycle: "idle".into(),
                    phase: Some("Idle".into()),
                    worktree_path: None,
                    active_headline: None,
                    description: Some("Verify record constructor".into()),
                    initial_prompt: Some("Check record constructor".into()),
                    model: None,
                    effort: None,
                    task_board_rev: None,
                    todos: Vec::new(),
                }),
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "conv_worker".into(),
                    turn_id: "t1".into(),
                    prompt_id: None,
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ConversationPhaseChanged {
                    conversation_id: "conv_worker".into(),
                    lifecycle: "idle".into(),
                    phase: "Idle".into(),
                },
            ),
            &mut app,
        );

        let phase1_markers: Vec<String> = app.agents[&id].subagent_views["conv_worker"]
            .scrollback
            .iter_entries()
            .filter_map(|(_, e)| match &e.block {
                RenderBlock::SessionEvent(b) if matches!(b.event, SessionEvent::TurnCompleted { .. }) => {
                    Some(b.event.message())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            phase1_markers.len(),
            1,
            "Phase 1 must emit exactly one TurnCompleted footer, got {phase1_markers:?}"
        );
        assert!(
            phase1_markers[0].starts_with("Reported to main \u{00b7} Worked for 10m"),
            "expected honest duration and parent delivery label, got {:?}",
            phase1_markers[0]
        );
        assert!(
            app.agents[&id].subagent_views["conv_worker"]
                .session
                .state
                .is_idle(),
            "child view must return to Idle after TurnCompleted"
        );

        // Phase 2 runs cleanly with its own TurnCompleted footer.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "conv_worker".into(),
                    turn_id: "t2".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        );
        app.agents
            .get_mut(&id)
            .unwrap()
            .subagent_views
            .get_mut("conv_worker")
            .unwrap()
            .session
            .turn_started_at = Some(Instant::now() - Duration::from_secs(12));
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "conv_worker".into(),
                    turn_id: "t2".into(),
                    prompt_id: None,
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        );
        let phase2_markers: Vec<String> = app.agents[&id].subagent_views["conv_worker"]
            .scrollback
            .iter_entries()
            .filter_map(|(_, e)| match &e.block {
                RenderBlock::SessionEvent(b) if matches!(b.event, SessionEvent::TurnCompleted { .. }) => {
                    Some(b.event.message())
                }
                _ => None,
            })
            .collect();
        assert_eq!(phase2_markers.len(), 2);
        assert!(
            phase2_markers[1].starts_with("Reported to main \u{00b7} Worked for 12s"),
            "Phase 2 must record its own fresh duration, got {:?}",
            phase2_markers[1]
        );
    }

    #[test]
    fn nested_child_delivery_footer_refreshes_when_parent_title_arrives_later() {
        use crate::scrollback::blocks::SessionEvent;

        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Parent child starts without semantic title yet; grandchild reports to it.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(SubagentEntry {
                    conversation_id: "conv_parent".into(),
                    parent_id: Some("main".into()),
                    profile_id: "software-architect".into(),
                    lifecycle: "active".into(),
                    phase: Some("Sampling".into()),
                    worktree_path: None,
                    active_headline: None,
                    description: None,
                    initial_prompt: None,
                    model: None,
                    effort: None,
                    task_board_rev: None,
                    todos: Vec::new(),
                }),
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(SubagentEntry {
                    conversation_id: "conv_grand".into(),
                    parent_id: Some("conv_parent".into()),
                    profile_id: "explore".into(),
                    lifecycle: "active".into(),
                    phase: Some("Sampling".into()),
                    worktree_path: None,
                    active_headline: None,
                    description: Some("Scan bytecode reader".into()),
                    initial_prompt: Some("Inspect reader".into()),
                    model: None,
                    effort: None,
                    task_board_rev: None,
                    todos: Vec::new(),
                }),
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "conv_grand".into(),
                    turn_id: "gt1".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "conv_grand".into(),
                    turn_id: "gt1".into(),
                    prompt_id: None,
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        );

        // Sideband title arrives for `conv_parent` -> grandchild footer refreshes in place!
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(SubagentEntry {
                    conversation_id: "conv_parent".into(),
                    parent_id: Some("main".into()),
                    profile_id: "software-architect".into(),
                    lifecycle: "active".into(),
                    phase: Some("Sampling".into()),
                    worktree_path: None,
                    active_headline: None,
                    description: Some("Design Java 17 record recovery".into()),
                    initial_prompt: None,
                    model: None,
                    effort: None,
                    task_board_rev: None,
                    todos: Vec::new(),
                }),
            ),
            &mut app,
        );
        let footer = app.agents[&id].subagent_views["conv_grand"]
            .scrollback
            .iter_entries()
            .find_map(|(_, e)| match &e.block {
                RenderBlock::SessionEvent(b) if matches!(b.event, SessionEvent::TurnCompleted { .. }) => {
                    Some(b.event.message())
                }
                _ => None,
            })
            .expect("grandchild completion footer present");
        assert!(
            footer.starts_with("Reported to Design Java 17 record recovery"),
            "nested parent title must refresh in place on grandchild footer, got {footer:?}"
        );
    }

    #[test]
    fn goal_updated_resets_elapsed_floor_for_new_goal_instance() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        let mut old_goal = grow_runtime::GoalState::new("First Goal", None);
        old_goal.created_at = "2026-12-03T01:00:00Z".into();
        old_goal.updated_at = "2026-12-03T01:45:00Z".into();
        old_goal.status = grow_runtime::GoalStatus::Completed;
        handle_runtime_event(
            RuntimeEventEnvelope::session(sid.0.to_string(), RuntimeEvent::GoalUpdated(Some(old_goal))),
            &mut app,
        );
        assert!(
            app.agents[&id]
                .session
                .goal_state
                .as_ref()
                .unwrap()
                .elapsed_ms
                >= 40 * 60 * 1000
        );

        let new_goal = grow_runtime::GoalState::new("Second Goal", None);
        handle_runtime_event(
            RuntimeEventEnvelope::session(sid.0.to_string(), RuntimeEvent::GoalUpdated(Some(new_goal))),
            &mut app,
        );
        let shown = app.agents[&id].session.goal_state.as_ref().unwrap();
        assert_eq!(shown.objective, "Second Goal");
        assert!(
            shown.elapsed_ms < 10_000,
            "new Goal must not inherit previous Goal's elapsed floor, got {}ms",
            shown.elapsed_ms
        );
    }

    #[test]
    fn attempt_retry_discards_failed_draft_preserves_prior_step_and_updates_retry_activity() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Step 1 committed output + tool row (must survive step 2's retry).
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "main".into(),
                    turn_id: "t-retry".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-retry".into(),
                    request_ref: Some("req-1".into()),
                    attempt: Some(1),
                    delta: "Step 1 done.".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t-retry".into(),
                    call_id: "call-1".into(),
                    call_ref: "ref-1".into(),
                    tool_name: "read".into(),
                    status: ToolCallLifecycle::Completed,
                    raw_input: Some(json!({"path": "Cargo.toml"})),
                    raw_output: Some(json!("ok")),
                    output_text: Some("ok".into()),
                    diff_preview: None,
                    schedule: None,
                    is_error: false,
                },
            ),
            &mut app,
        );

        // Step 2 attempt 1 streams partial thinking + text, then fails mid-stream.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ReasoningDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-retry".into(),
                    request_ref: Some("req-2".into()),
                    attempt: Some(1),
                    delta: "broken thinking draft".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-retry".into(),
                    request_ref: Some("req-2".into()),
                    attempt: Some(1),
                    delta: "half-written answer".into(),
                },
            ),
            &mut app,
        );

        // Non-turn sideband retry must NOT discard foreground draft or set foreground retry activity.
        assert!(!handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::AttemptRetry {
                    conversation_id: "main".into(),
                    turn_id: None,
                    request_ref: "req-sb".into(),
                    purpose: "sideband".into(),
                    model: "magpie/grok-4.7-fast".into(),
                    failed_attempt: 1,
                    next_attempt: 2,
                    max_attempts: 4,
                    delay_ms: 500,
                    code: "rate-limit".into(),
                    had_delta: false,
                    detail: Some("HTTP 429".into()),
                },
            ),
            &mut app,
        ));
        assert!(!matches!(
            app.agents[&id].session.turn_activity(),
            Some(TurnActivity::Retrying { .. })
        ));

        // Turn retry arrives -> discards req-2 attempt 1 (both thinking and text) and sets Retrying.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::AttemptRetry {
                    conversation_id: "main".into(),
                    turn_id: Some("t-retry".into()),
                    request_ref: "req-2".into(),
                    purpose: "turn".into(),
                    model: "magpie/grok-4.7-fast".into(),
                    failed_attempt: 1,
                    next_attempt: 2,
                    max_attempts: 4,
                    delay_ms: 750,
                    code: "transport".into(),
                    had_delta: true,
                    detail: Some("stream-read-exception, 4820 B, 6.1s".into()),
                },
            ),
            &mut app,
        ));

        let activity = app.agents[&id].session.turn_activity();
        assert_eq!(
            activity,
            Some(TurnActivity::Retrying {
                attempt: 2,
                max_retries: 4,
                delay_ms: 750,
                reason: "stream-read-exception".into(),
            })
        );

        // Step 2 attempt 2 streams fresh output -> clears retry activity and never concatenates failed draft.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-retry".into(),
                    request_ref: Some("req-2".into()),
                    attempt: Some(2),
                    delta: "Clean final answer.".into(),
                },
            ),
            &mut app,
        );
        assert!(
            !matches!(
                app.agents[&id].session.turn_activity(),
                Some(TurnActivity::Retrying { .. })
            ),
            "streaming next attempt must clear Retrying activity"
        );

        let agent_texts: Vec<String> = app.agents[&id]
            .scrollback
            .iter_entries()
            .filter_map(|(_, e)| match &e.block {
                RenderBlock::AgentMessage(m) => Some(m.text().to_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(agent_texts, vec!["Step 1 done.", "Clean final answer."]);
        let has_broken_thinking = app.agents[&id]
            .scrollback
            .iter_entries()
            .any(|(_, e)| matches!(&e.block, RenderBlock::Thinking(t) if t.text().contains("broken thinking draft")));
        assert!(!has_broken_thinking, "failed attempt thinking draft must be removed");
    }

    #[test]
    fn attempt_retry_pre_delta_and_child_conversation_update_status_cleanly() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Root pre-delta rate-limit retry preserves existing scrollback and shows Retrying (2/4 · rate-limit).
        app.agents
            .get_mut(&id)
            .unwrap()
            .scrollback
            .push_block(RenderBlock::user_prompt("hello"));
        let count_before = app.agents[&id].scrollback.len();
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::AttemptRetry {
                    conversation_id: "main".into(),
                    turn_id: Some("t-pre".into()),
                    request_ref: "req-pre".into(),
                    purpose: "turn".into(),
                    model: "magpie/grok-4.7-fast".into(),
                    failed_attempt: 1,
                    next_attempt: 2,
                    max_attempts: 4,
                    delay_ms: 1500,
                    code: "rate-limit".into(),
                    had_delta: false,
                    detail: Some("HTTP 429, retry after 2s".into()),
                },
            ),
            &mut app,
        );
        assert_eq!(app.agents[&id].scrollback.len(), count_before);
        assert_eq!(
            app.agents[&id].session.turn_activity(),
            Some(TurnActivity::Retrying {
                attempt: 2,
                max_retries: 4,
                delay_ms: 1500,
                reason: "rate-limit".into(),
            })
        );

        // Child conversation mid-stream retry discards child draft and sets activity_label.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "conv_retry_1".into(),
                    turn_id: "t-child-1".into(),
                    request_ref: Some("req-c1".into()),
                    attempt: Some(1),
                    delta: "partial child text".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::AttemptRetry {
                    conversation_id: "conv_retry_1".into(),
                    turn_id: Some("t-child-1".into()),
                    request_ref: "req-c1".into(),
                    purpose: "turn".into(),
                    model: "magpie/claude-opus-5-5".into(),
                    failed_attempt: 1,
                    next_attempt: 2,
                    max_attempts: 4,
                    delay_ms: 800,
                    code: "transport".into(),
                    had_delta: true,
                    detail: Some("http-5xx, HTTP 502, 420ms".into()),
                },
            ),
            &mut app,
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_retry_1"]
                .activity_label
                .as_deref(),
            Some("Retrying (2/4 in 800ms · http-5xx, HTTP 502)")
        );
        let child_has_partial = app.agents[&id].subagent_views["conv_retry_1"]
            .scrollback
            .iter_entries()
            .any(|(_, e)| matches!(&e.block, RenderBlock::AgentMessage(m) if m.text().contains("partial child text")));
        assert!(!child_has_partial, "child failed attempt draft must be removed");
    }

    #[test]
    fn format_retry_activity_core_handles_all_delay_and_reason_combinations() {
        use crate::stream::tracker::{format_retry_activity_core, format_retry_delay_short};

        assert_eq!(format_retry_delay_short(0), None);
        assert_eq!(format_retry_delay_short(750).as_deref(), Some("750ms"));
        assert_eq!(format_retry_delay_short(1_000).as_deref(), Some("1s"));
        assert_eq!(format_retry_delay_short(8_000).as_deref(), Some("8s"));
        assert_eq!(format_retry_delay_short(59_500).as_deref(), Some("1m"));
        assert_eq!(format_retry_delay_short(60_000).as_deref(), Some("1m"));
        assert_eq!(format_retry_delay_short(65_000).as_deref(), Some("1m5s"));
        assert!(format_retry_delay_short(u64::MAX).is_some());

        assert_eq!(
            format_retry_activity_core(2, 10, 8_000, "sse-error-token"),
            "Retrying (2/10 in 8s · sse-error-token)"
        );
        assert_eq!(
            format_retry_activity_core(2, 4, 0, "rate-limit"),
            "Retrying (2/4 · rate-limit)"
        );
        assert_eq!(
            format_retry_activity_core(3, 10, 60_000, ""),
            "Retrying (3/10 in 1m)"
        );
        assert_eq!(
            format_retry_activity_core(3, 0, 0, ""),
            "Retrying (attempt 3)"
        );
    }

    #[test]
    fn compaction_settled_renders_chronologically_across_multi_compaction_turn_and_later_failure() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "main".into(),
                    turn_id: "t-comp-order".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        );
        // Step 1 streams tagged reasoning + text, invokes a tool call (which closes active
        // streaming previews without clearing `sampling_preview_entries`), then Compaction #1
        // settles. In fullscreen TUI nothing is marked committed; Compaction #1 MUST still
        // append after the tool call instead of jumping ahead of Step 1's thinking/text.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ReasoningDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-comp-order".into(),
                    request_ref: Some("req-step-1".into()),
                    attempt: Some(1),
                    delta: "analyzing workspace".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-comp-order".into(),
                    request_ref: Some("req-step-1".into()),
                    attempt: Some(1),
                    delta: "reading a.rs".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t-comp-order".into(),
                    call_id: "c1".into(),
                    call_ref: "r1".into(),
                    tool_name: "read".into(),
                    status: ToolCallLifecycle::Completed,
                    raw_input: Some(json!({"path": "a.rs"})),
                    raw_output: Some(json!("ok")),
                    output_text: Some("ok".into()),
                    diff_preview: None,
                    schedule: None,
                    is_error: false,
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::CompactionSettled {
                    conversation_id: "main".into(),
                    trigger: "blocking".into(),
                    compacted: true,
                    before_tokens: Some(400_000),
                    after_tokens: Some(20_000),
                },
            ),
            &mut app,
        );
        // Step 2 produces another tool call, then Compaction #2 settles.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t-comp-order".into(),
                    call_id: "c2".into(),
                    call_ref: "r2".into(),
                    tool_name: "read".into(),
                    status: ToolCallLifecycle::Completed,
                    raw_input: Some(json!({"path": "b.rs"})),
                    raw_output: Some(json!("ok")),
                    output_text: Some("ok".into()),
                    diff_preview: None,
                    schedule: None,
                    is_error: false,
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::CompactionSettled {
                    conversation_id: "main".into(),
                    trigger: "blocking".into(),
                    compacted: true,
                    before_tokens: Some(492_500),
                    after_tokens: Some(15_400),
                },
            ),
            &mut app,
        );
        // Post-compaction work succeeds, then a later unrelated TurnFailed occurs.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t-comp-order".into(),
                    call_id: "c3".into(),
                    call_ref: "r3".into(),
                    tool_name: "read".into(),
                    status: ToolCallLifecycle::Completed,
                    raw_input: Some(json!({"path": "c.rs"})),
                    raw_output: Some(json!("ok")),
                    output_text: Some("ok".into()),
                    diff_preview: None,
                    schedule: None,
                    is_error: false,
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnFailed {
                    conversation_id: "main".into(),
                    turn_id: "t-comp-order".into(),
                    prompt_id: None,
                    code: "transport".into(),
                    message: "sse-error-token, 1071 B, 17.2s".into(),
                },
            ),
            &mut app,
        );

        let kinds: Vec<&'static str> = app.agents[&id]
            .scrollback
            .iter_entries()
            .map(|(_, e)| match &e.block {
                RenderBlock::Thinking(_) => "thinking",
                RenderBlock::AgentMessage(_) => "agent",
                RenderBlock::ToolCall(_) => "tool",
                RenderBlock::SessionEvent(se) => match &se.event {
                    SessionEvent::CompactionCompleted {
                        tokens_before: 400_000,
                        tokens_after: 20_000,
                        ..
                    } => "compact-1",
                    SessionEvent::CompactionCompleted {
                        tokens_before: 492_500,
                        tokens_after: 15_400,
                        ..
                    } => "compact-2",
                    SessionEvent::TurnFailed { .. } => "turn-failed",
                    _ => "other-event",
                },
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "thinking",
                "agent",
                "tool",
                "compact-1",
                "tool",
                "compact-2",
                "tool",
                "turn-failed",
            ],
            "compactions must stay in chronological order after Step 1 thinking/text/tool and ahead of post-compaction tools and later TurnFailed"
        );
    }

    #[test]
    fn compaction_settled_mid_stream_inserts_before_uncommitted_preview_preserving_minimal_tail_and_retry_discard() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-comp".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        );
        // Attempt 1 streams thinking (already committed in pager-minimal) and active AgentMessage.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ReasoningDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-comp".into(),
                    request_ref: Some("req-bg".into()),
                    attempt: Some(1),
                    delta: "initial thought".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-comp".into(),
                    request_ref: Some("req-bg".into()),
                    attempt: Some(1),
                    delta: "part 1 ".into(),
                },
            ),
            &mut app,
        );

        // Simulate pager-minimal having already committed the finished Thinking block while
        // AgentMessage remains uncommitted at the tail (`is_last == true`).
        let thinking_idx = app.agents[&id]
            .scrollback
            .iter_entries()
            .enumerate()
            .find_map(|(idx, (_, e))| matches!(e.block, RenderBlock::Thinking(_)).then_some(idx))
            .expect("thinking entry");
        app.agents
            .get_mut(&id)
            .unwrap()
            .scrollback
            .mark_committed(thinking_idx);

        // Background compaction settles mid-stream: MUST insert before uncommitted AgentMessage
        // (and after committed Thinking), keeping AgentMessage as the final entry!
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::CompactionSettled {
                    conversation_id: "main".into(),
                    trigger: "background".into(),
                    compacted: true,
                    before_tokens: Some(360_000),
                    after_tokens: Some(18_000),
                },
            ),
            &mut app,
        );

        // Trailing delta still appends into the same uncommitted final AgentMessage.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-comp".into(),
                    request_ref: Some("req-bg".into()),
                    attempt: Some(1),
                    delta: "part 2".into(),
                },
            ),
            &mut app,
        );

        let entries_mid: Vec<(&'static str, Option<String>)> = app.agents[&id]
            .scrollback
            .iter_entries()
            .map(|(_, e)| match &e.block {
                RenderBlock::Thinking(_) => ("thinking", None),
                RenderBlock::SessionEvent(se)
                    if matches!(se.event, SessionEvent::CompactionCompleted { .. }) =>
                {
                    ("compact", None)
                }
                RenderBlock::AgentMessage(m) => ("agent", Some(m.text().to_owned())),
                _ => ("other", None),
            })
            .collect();
        assert_eq!(
            entries_mid,
            vec![
                ("thinking", None),
                ("compact", None),
                ("agent", Some("part 1 part 2".to_owned())),
            ],
            "mid-stream background compaction must stay ahead of uncommitted final AgentMessage"
        );

        // Mid-stream AttemptRetry still discards the uncommitted AgentMessage draft cleanly
        // while keeping the settled CompactionCompleted block intact.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::AttemptRetry {
                    conversation_id: "main".into(),
                    turn_id: Some("t-bg-comp".into()),
                    request_ref: "req-bg".into(),
                    purpose: "turn".into(),
                    model: "magpie/gpt-6.2-sol".into(),
                    failed_attempt: 1,
                    next_attempt: 2,
                    max_attempts: 10,
                    delay_ms: 2_000,
                    code: "transport".into(),
                    had_delta: true,
                    detail: Some("sse-error-token, 1071 B, 17.2s".into()),
                },
            ),
            &mut app,
        );
        let has_compaction = app.agents[&id].scrollback.iter_entries().any(|(_, e)| {
            matches!(
                &e.block,
                RenderBlock::SessionEvent(se)
                    if matches!(se.event, SessionEvent::CompactionCompleted { .. })
            )
        });
        let has_failed_draft = app.agents[&id].scrollback.iter_entries().any(|(_, e)| {
            matches!(&e.block, RenderBlock::AgentMessage(m) if m.text().contains("part 1"))
        });
        assert!(has_compaction, "compaction record must survive attempt retry");
        assert!(!has_failed_draft, "failed attempt draft must still be discarded cleanly");
    }

    #[test]
    fn compaction_settled_mid_stream_contiguous_uncommitted_thinking_and_zero_token_notice() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-contig".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        );
        // Earlier text + tool call under the same `(request_ref, attempt)` creates a non-preview
        // barrier that contiguous backward walking must NOT jump across.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-contig".into(),
                    request_ref: Some("req-c".into()),
                    attempt: Some(1),
                    delta: "pre-tool".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ToolCallState {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-contig".into(),
                    call_id: "tc-1".into(),
                    call_ref: "rc-1".into(),
                    tool_name: "read".into(),
                    status: ToolCallLifecycle::Completed,
                    raw_input: Some(json!({"path": "x.rs"})),
                    raw_output: Some(json!("ok")),
                    output_text: Some("ok".into()),
                    diff_preview: None,
                    schedule: None,
                    is_error: false,
                },
            ),
            &mut app,
        );
        // Active streaming phase with BOTH uncommitted Thinking and uncommitted AgentMessage.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::ReasoningDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-contig".into(),
                    request_ref: Some("req-c".into()),
                    attempt: Some(1),
                    delta: "post-tool thought".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-contig".into(),
                    request_ref: Some("req-c".into()),
                    attempt: Some(1),
                    delta: "hello ".into(),
                },
            ),
            &mut app,
        );
        // 1. Token-bearing mid-stream compaction inserts before uncommitted Thinking, AFTER Tool.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::CompactionSettled {
                    conversation_id: "main".into(),
                    trigger: "background".into(),
                    compacted: true,
                    before_tokens: Some(300_000),
                    after_tokens: Some(15_000),
                },
            ),
            &mut app,
        );
        // 2. Zero-token mid-stream compaction notice also routes through `record_compaction_block`,
        //    staying ahead of uncommitted Thinking + AgentMessage so AgentMessage remains last.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::CompactionSettled {
                    conversation_id: "main".into(),
                    trigger: "background".into(),
                    compacted: true,
                    before_tokens: None,
                    after_tokens: None,
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "main".into(),
                    turn_id: "t-bg-contig".into(),
                    request_ref: Some("req-c".into()),
                    attempt: Some(1),
                    delta: "world".into(),
                },
            ),
            &mut app,
        );

        let entries: Vec<(&'static str, Option<String>)> = app.agents[&id]
            .scrollback
            .iter_entries()
            .map(|(_, e)| match &e.block {
                RenderBlock::AgentMessage(m) => ("agent", Some(m.text().to_owned())),
                RenderBlock::ToolCall(_) => ("tool", None),
                RenderBlock::Thinking(_) => ("thinking", None),
                RenderBlock::SessionEvent(se)
                    if matches!(se.event, SessionEvent::CompactionCompleted { .. }) =>
                {
                    ("compact", None)
                }
                RenderBlock::Notice(n) if n.text.contains("Conversation context compacted") => {
                    ("compact-notice", None)
                }
                _ => ("other", None),
            })
            .collect();
        assert_eq!(
            entries,
            vec![
                ("agent", Some("pre-tool".to_owned())),
                ("tool", None),
                ("compact", None),
                ("compact-notice", None),
                ("thinking", None),
                ("agent", Some("hello world".to_owned())),
            ],
            "contiguous walk must insert before uncommitted Thinking without crossing ToolCall, keeping active AgentMessage at tail"
        );
    }

    #[test]
    fn format_child_tool_activity_formats_mcp_and_builtin_tools_cleanly() {
        for (args, expected) in [
            (json!({"query":"notes"}), "Searching tools"),
            (json!({"names":["mcp__docs__open"]}), "Activating tools"),
        ] {
            assert_eq!(
                format_child_tool_activity("search_tools", ToolCallLifecycle::Running, Some(&args)),
                expected,
            );
        }
        assert_eq!(
            format_child_tool_activity("mcp__atlas__project", ToolCallLifecycle::Running, None),
            "Calling Atlas · project"
        );
        assert_eq!(
            format_child_tool_activity("mcp__atlas__project", ToolCallLifecycle::Queued, None),
            "Queued: Atlas · project"
        );
        assert_eq!(
            format_child_tool_activity(
                "mcp__atlas__project",
                ToolCallLifecycle::AwaitingApproval,
                None
            ),
            "Waiting approval: Atlas · project"
        );
        assert_eq!(
            format_child_tool_activity(
                "mcp__atlas__project",
                ToolCallLifecycle::Backgrounded,
                None
            ),
            "Backgrounded: Atlas · project"
        );
        assert_eq!(
            format_child_tool_activity("lsp", ToolCallLifecycle::Running, None),
            "Running LSP"
        );
        assert_eq!(
            format_child_tool_activity("conversation_terminate", ToolCallLifecycle::Running, None),
            "Terminating conversation"
        );
        assert_eq!(
            format_child_tool_activity("conversation_configure", ToolCallLifecycle::Running, None),
            "Configuring conversation"
        );
        assert_eq!(
            format_child_tool_activity("conversation_delegate", ToolCallLifecycle::Running, None),
            "Delegating to conversation"
        );
        assert_eq!(
            format_child_tool_activity("plan_control", ToolCallLifecycle::Running, None),
            "Updating plan"
        );
        assert_eq!(infer_tool_kind("list_dir"), event_model::ToolKind::Other);
        assert_eq!(infer_tool_kind("lsp"), event_model::ToolKind::Other);
        assert_eq!(
            infer_tool_kind("hashline_edit"),
            event_model::ToolKind::Edit
        );
    }

    #[test]
    fn closing_cancelled_child_preserves_cancelled_status_on_closed_snapshot() {
        let mut app = crate::app::root::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        let running_entry = SubagentEntry {
            conversation_id: "conv_close_1".into(),
            parent_id: Some("main".into()),
            profile_id: "coder".into(),
            lifecycle: "active".into(),
            phase: Some("Sampling".into()),
            description: Some("Worker".into()),
            active_headline: None,
            task_board_rev: None,
            todos: Vec::new(),
            initial_prompt: Some("work".into()),
            model: Some("openai/gpt-5".into()),
            effort: None,
            worktree_path: None,
        };
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(running_entry.clone()),
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCancelled {
                    conversation_id: "conv_close_1".into(),
                    turn_id: "t1".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        );
        let closed_entry = SubagentEntry {
            lifecycle: "closed".into(),
            ..running_entry.clone()
        };
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(closed_entry),
            ),
            &mut app,
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_close_1"]
                .status
                .as_deref(),
            Some("cancelled"),
            "subsequent closed snapshot must not overwrite cancelled status with completed"
        );

        // Likewise, TurnFailed followed by SubagentUpdated(lifecycle="closed") must preserve "failed".
        let failing_entry = SubagentEntry {
            conversation_id: "conv_fail_1".into(),
            ..running_entry
        };
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(failing_entry.clone()),
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnFailed {
                    conversation_id: "conv_fail_1".into(),
                    turn_id: "t2".into(),
                    prompt_id: None,
                    code: "model-error".into(),
                    message: "upstream failed".into(),
                },
            ),
            &mut app,
        );
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(SubagentEntry {
                    lifecycle: "closed".into(),
                    ..failing_entry
                }),
            ),
            &mut app,
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_fail_1"]
                .status
                .as_deref(),
            Some("failed"),
            "subsequent closed snapshot must not overwrite failed status with completed"
        );
    }

    #[test]
    fn sync_bg_tasks_propagates_failure_status_and_refreshes_tail_output() {
        use std::io::Write;

        let mut tmp = tempfile::NamedTempFile::new().expect("temp output file");
        let mut app = crate::app::root::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Initial spawn with empty file.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::BackgroundTasksUpdated(vec![MonitorTaskEntry {
                    task_id: "bg-fail".into(),
                    command: "cargo test".into(),
                    description: Some("Run suite".into()),
                    is_monitor: false,
                    output_file: tmp.path().to_path_buf(),
                    running: true,
                    exit_code: None,
                    signal: None,
                }]),
            ),
            &mut app,
        );
        assert_eq!(
            app.agents[&id].session.bg_tasks["bg-fail"].status,
            BgTaskStatus::Running
        );
        assert!(app.agents[&id].session.bg_tasks["bg-fail"].stdout.is_empty());

        // Write output and deliver completion with non-zero exit code.
        writeln!(tmp, "running 1 test").unwrap();
        writeln!(tmp, "FAILED").unwrap();
        tmp.flush().unwrap();
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::BackgroundTasksUpdated(vec![MonitorTaskEntry {
                    task_id: "bg-fail".into(),
                    command: "cargo test".into(),
                    description: Some("Run suite".into()),
                    is_monitor: false,
                    output_file: tmp.path().to_path_buf(),
                    running: false,
                    exit_code: Some(101),
                    signal: None,
                }]),
            ),
            &mut app,
        );
        let task = &app.agents[&id].session.bg_tasks["bg-fail"];
        assert_eq!(task.status, BgTaskStatus::Failed);
        assert_eq!(task.exit_code, Some(101));
        assert_eq!(task.signal, None);
        assert_eq!(task.stdout, "running 1 test\nFAILED\n");
        assert_eq!(task.stdout_line_count, 2);

        // Signal-terminated tasks also map to Failed with signal preserved.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::BackgroundTasksUpdated(vec![MonitorTaskEntry {
                    task_id: "bg-fail".into(),
                    command: "cargo test".into(),
                    description: Some("Run suite".into()),
                    is_monitor: false,
                    output_file: tmp.path().to_path_buf(),
                    running: false,
                    exit_code: None,
                    signal: Some("SIGTERM".into()),
                }]),
            ),
            &mut app,
        );
        let task = &app.agents[&id].session.bg_tasks["bg-fail"];
        assert_eq!(task.status, BgTaskStatus::Failed);
        assert_eq!(task.exit_code, None);
        assert_eq!(task.signal.as_deref(), Some("SIGTERM"));

        // Oversized output files keep the trailing BG_TASK_MAX_STDOUT window cleanly.
        let mut big_tmp = tempfile::NamedTempFile::new().expect("big temp file");
        let prefix_chunk = "A".repeat(1024 * 1024);
        for _ in 0..10 {
            big_tmp.write_all(prefix_chunk.as_bytes()).unwrap();
        }
        big_tmp
            .write_all("中文尾部输出-TAIL_MARKER\n".as_bytes())
            .unwrap();
        big_tmp.flush().unwrap();

        let task_mut = app
            .agents
            .get_mut(&id)
            .unwrap()
            .session
            .bg_tasks
            .get_mut("bg-fail")
            .unwrap();
        task_mut.output_file = big_tmp.path().to_string_lossy().into_owned();
        assert!(task_mut.refresh_stdout_from_file());
        assert!(task_mut.truncated);
        assert!(task_mut.stdout.len() <= crate::app::session::BG_TASK_MAX_STDOUT);
        assert!(task_mut.stdout.ends_with("中文尾部输出-TAIL_MARKER\n"));
    }

    #[test]
    fn child_task_board_updates_stay_isolated_from_root_and_respect_rev_precedence() {
        use tools::implementations::grow_build::todo::{TodoItem, TodoPriority, TodoStatus};

        let mk = |content: &str, status: TodoStatus| TodoItem {
            content: content.into(),
            priority: TodoPriority::Medium,
            status,
            meta: None,
        };

        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // 1. Root sets its own 2-item TaskBoard.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TaskBoardUpdated {
                    conversation_id: "main".into(),
                    rev: Some(1),
                    active_headline: Some("Root goal".into()),
                    todos: vec![
                        mk("Root A", TodoStatus::Completed),
                        mk("Root B", TodoStatus::InProgress),
                    ],
                },
            ),
            &mut app,
        ));
        assert_eq!(app.agents[&id].todo.counts().total(), 2);

        // 2. Child emits a 5-state TaskBoard update at rev=5.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TaskBoardUpdated {
                    conversation_id: "conv_coder".into(),
                    rev: Some(5),
                    active_headline: Some("Patching parser".into()),
                    todos: vec![
                        mk("Done 1", TodoStatus::Completed),
                        mk("Done 2", TodoStatus::Completed),
                        mk("Active", TodoStatus::InProgress),
                        mk("Blocked", TodoStatus::Blocked),
                        mk("Pending", TodoStatus::Pending),
                    ],
                },
            ),
            &mut app,
        ));

        // Root TodoPane MUST remain completely isolated (still only its 2 items).
        assert_eq!(app.agents[&id].todo.todos().len(), 2);
        assert_eq!(app.agents[&id].todo.counts().total(), 2);

        // Child TodoPane & SubagentInfo reflect all 5 items + blocked count + headline.
        let child_counts = app.agents[&id].subagent_views["conv_coder"].todo.counts();
        assert_eq!(child_counts.completed, 2);
        assert_eq!(child_counts.in_progress, 1);
        assert_eq!(child_counts.blocked, 1);
        assert_eq!(child_counts.pending, 1);
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_coder"].task_board_counts,
            child_counts
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_coder"]
                .active_headline
                .as_deref(),
            Some("Patching parser")
        );

        // 3. Generic streaming TextDelta / PhaseChanged must NOT clobber `active_headline`.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "conv_coder".into(),
                    turn_id: "t1".into(),
                    request_ref: None,
                    attempt: None,
                    delta: "working...".into(),
                },
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_coder"]
                .active_headline
                .as_deref(),
            Some("Patching parser")
        );

        // 4. Live empty clear at rev=6 clears child todos and clears active_headline on None.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TaskBoardUpdated {
                    conversation_id: "conv_coder".into(),
                    rev: Some(6),
                    active_headline: None,
                    todos: Vec::new(),
                },
            ),
            &mut app,
        ));
        assert!(app.agents[&id].subagent_views["conv_coder"].todo.todos().is_empty());
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_coder"].active_headline,
            None
        );

        // 5. Stale incremental SubagentUpdated (rev <= 6 or None) MUST NOT overwrite live rev=6 clear.
        for stale_rev in [Some(5), Some(6), None] {
            assert!(handle_runtime_event(
                RuntimeEventEnvelope::session(
                    sid.0.to_string(),
                    RuntimeEvent::SubagentUpdated(SubagentEntry {
                        conversation_id: "conv_coder".into(),
                        parent_id: Some("main".into()),
                        profile_id: "coder".into(),
                        lifecycle: "active".into(),
                        phase: Some("Sampling".into()),
                        worktree_path: None,
                        active_headline: Some("Stale headline".into()),
                        description: Some("Coder worker".into()),
                        initial_prompt: None,
                        model: None,
                        effort: None,
                        task_board_rev: stale_rev,
                        todos: vec![mk("Stale item", TodoStatus::Pending)],
                    }),
                ),
                &mut app,
            ));
            assert!(
                app.agents[&id].subagent_views["conv_coder"].todo.todos().is_empty(),
                "stale SubagentUpdated rev={stale_rev:?} must not revive cleared TaskBoard"
            );
            assert_eq!(
                app.agents[&id].session.subagent_sessions["conv_coder"].active_headline,
                None,
                "stale SubagentUpdated rev={stale_rev:?} must not clobber live-cleared active_headline"
            );
        }

        // 6. Authoritative snapshot (e.g. /resume or /rewind lowering rev to 2) converges both root and child without flash.
        let snap = grow_runtime::SessionRuntimeSnapshot {
            session_id: sid.0.to_string(),
            title: "Rewound session".into(),
            manual_title: false,
            cwd: PathBuf::from("/tmp"),
            worktree_path: None,
            behavior: tools::types::BehaviorId::Normal,
            behavior_availability: None,
            permission_mode: grow_runtime::PermissionMode::Ask,
            agent_name: "grow".into(),
            model_state: grow_runtime::types::SessionModelState::new("test-model", Vec::new()),
            context: grow_runtime::types::ContextInfo::default(),
            usage: grow_runtime::types::PromptUsage::default(),
            task_board_rev: Some(1),
            active_headline: None,
            todos: vec![mk("Rewound root", TodoStatus::Pending)],
            goal: None,
            draft_queue: Vec::new(),
            scheduled_tasks: Vec::new(),
            background_tasks: Vec::new(),
            subagents: vec![SubagentEntry {
                conversation_id: "conv_coder".into(),
                parent_id: Some("main".into()),
                profile_id: "coder".into(),
                lifecycle: "active".into(),
                phase: Some("Sampling".into()),
                worktree_path: None,
                active_headline: Some("Rewound child step".into()),
                description: Some("Coder worker".into()),
                initial_prompt: None,
                model: None,
                effort: None,
                task_board_rev: Some(2),
                todos: vec![
                    mk("Child rewound 1", TodoStatus::Completed),
                    mk("Child rewound 2", TodoStatus::Blocked),
                ],
            }],
            available_tools: Vec::new(),
            safe_points: Vec::new(),
            history: grow_runtime::HistoryMeta::default(),
        };
        apply_snapshot_to_agent(app.agents.get_mut(&id).unwrap(), &snap, false);
        assert_eq!(app.agents[&id].todo.todos().len(), 1);
        assert_eq!(app.agents[&id].todo.rev(), Some(1));
        assert!(!app.agents[&id].todo.badge_flash_active_at(Instant::now()));

        let child_view = &app.agents[&id].subagent_views["conv_coder"];
        assert_eq!(child_view.todo.rev(), Some(2));
        assert_eq!(child_view.todo.todos().len(), 2);
        assert!(!child_view.todo.badge_flash_active_at(Instant::now()));
        let child_info = &app.agents[&id].session.subagent_sessions["conv_coder"];
        assert_eq!(child_info.task_board_counts.completed, 1);
        assert_eq!(child_info.task_board_counts.blocked, 1);
        assert_eq!(child_info.active_headline.as_deref(), Some("Rewound child step"));

        // 7. Subsequent live TaskBoardUpdated at rev=3 after /rewind to rev=2 continues updating normally.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TaskBoardUpdated {
                    conversation_id: "conv_coder".into(),
                    rev: Some(3),
                    active_headline: Some("Post-rewind live step".into()),
                    todos: vec![
                        mk("Child rewound 1", TodoStatus::Completed),
                        mk("Child rewound 2", TodoStatus::Completed),
                    ],
                },
            ),
            &mut app,
        ));
        let child_view = &app.agents[&id].subagent_views["conv_coder"];
        assert_eq!(child_view.todo.rev(), Some(3));
        assert_eq!(
            child_view.todo.active_headline(),
            Some("Post-rewind live step")
        );
        assert_eq!(child_view.todo.counts().completed, 2);
        assert_eq!(child_view.todo.counts().blocked, 0);
        let child_info = &app.agents[&id].session.subagent_sessions["conv_coder"];
        assert_eq!(child_info.active_headline.as_deref(), Some("Post-rewind live step"));
        assert_eq!(child_info.task_board_counts.completed, 2);
        assert_eq!(child_info.task_board_counts.blocked, 0);

        // 8. Root `main` TaskBoardUpdated also preserves `active_headline` on `root.todo`.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TaskBoardUpdated {
                    conversation_id: "main".into(),
                    rev: Some(9),
                    active_headline: Some("Synthesizing root goal report".into()),
                    todos: vec![mk("Root step", TodoStatus::InProgress)],
                },
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id].todo.active_headline(),
            Some("Synthesizing root goal report")
        );
    }

    #[test]
    fn subagent_updated_syncs_and_clears_reasoning_effort_across_child_view_open() {
        use tool_types::ReasoningEffort;
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Give parent a non-None reasoning effort so cloning into child_session would leak it
        // unless `ensure_child_subagent_inner` overrides it authoritatively.
        app.agents.get_mut(&id).unwrap().session.models.reasoning_effort =
            Some(ReasoningEffort::Max);

        // 1. Initial child SubagentUpdated with explicit model + high effort.
        let initial = SubagentEntry {
            conversation_id: "conv_eff_1".into(),
            parent_id: Some("main".into()),
            profile_id: "coder".into(),
            lifecycle: "active".into(),
            phase: Some("Sampling".into()),
            worktree_path: None,
            active_headline: None,
            description: Some("Effort worker".into()),
            initial_prompt: Some("Refactor module".into()),
            model: Some("openai/gpt-5".into()),
            effort: Some("high".into()),
            task_board_rev: None,
            todos: Vec::new(),
        };
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(initial.clone()),
            ),
            &mut app,
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_eff_1"].reasoning_effort,
            Some(ReasoningEffort::High)
        );
        assert_eq!(
            app.agents[&id].subagent_views["conv_eff_1"]
                .session
                .models
                .current
                .as_ref()
                .map(|m| m.0.as_ref()),
            Some("openai/gpt-5")
        );
        assert_eq!(
            app.agents[&id].subagent_views["conv_eff_1"]
                .session
                .models
                .reasoning_effort,
            Some(ReasoningEffort::High)
        );

        // 2. Placeholder streaming event (`entry_hint: None`) must NOT overwrite effort.
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TextDelta {
                    conversation_id: "conv_eff_1".into(),
                    turn_id: "t1".into(),
                    request_ref: None,
                    attempt: None,
                    delta: "working...".into(),
                },
            ),
            &mut app,
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_eff_1"].reasoning_effort,
            Some(ReasoningEffort::High)
        );
        assert_eq!(
            app.agents[&id].subagent_views["conv_eff_1"]
                .session
                .models
                .reasoning_effort,
            Some(ReasoningEffort::High)
        );

        // 3. Mid-flight `conversation_configure(effort: null)` clears effort to None on both
        //    SubagentInfo and child_view.session.models, surviving `sync_child_control_projection`.
        let cleared = SubagentEntry {
            model: Some("openai/gpt-5-mini".into()),
            effort: None,
            ..initial
        };
        handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::SubagentUpdated(cleared),
            ),
            &mut app,
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_eff_1"].model.as_deref(),
            Some("openai/gpt-5-mini")
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_eff_1"].reasoning_effort,
            None
        );
        assert_eq!(
            app.agents[&id].subagent_views["conv_eff_1"]
                .session
                .models
                .reasoning_effort,
            None
        );

        // Opening child view triggers `sync_child_control_projection`: must preserve None!
        sync_child_control_projection(app.agents.get_mut(&id).unwrap(), "conv_eff_1");
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_eff_1"].model.as_deref(),
            Some("openai/gpt-5-mini")
        );
        assert_eq!(
            app.agents[&id].session.subagent_sessions["conv_eff_1"].reasoning_effort,
            None
        );
    }

    #[test]
    fn session_scoped_models_updated_syncs_effort_fallback_and_isolates_tabs() {
        use grow_runtime::types::{ModelInfo, SessionModelState};
        use tool_types::ReasoningEffort;

        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id_a = AgentId(0);
        let sid_a = app.agents[&id_a].session.session_id.clone().unwrap();

        // Add a second tab (AgentId(1)) bound to a different session `sid_b`.
        let id_b = AgentId(1);
        let mut agent_b = crate::app::agent_view::test_agent_view(
            Some("session-peer-b"),
            std::path::PathBuf::from("/tmp"),
        );
        agent_b.session.models.current = Some(ModelId::new("peer/stay-model"));
        agent_b.session.models.reasoning_effort = Some(ReasoningEffort::Low);
        app.agents.insert(id_b, agent_b);

        let make_model = |id: &str, efforts: &[ReasoningEffort]| {
            let mut m = ModelInfo::new(id, id);
            m.reasoning_efforts = efforts
                .iter()
                .copied()
                .map(grow_runtime::types::ReasoningEffortOption::from_effort)
                .collect();
            m
        };
        let catalog = vec![
            make_model("mock/m-default", &[ReasoningEffort::Low, ReasoningEffort::High]),
            make_model("mock/m-pro", &[ReasoningEffort::High, ReasoningEffort::Max]),
            make_model("mock/m-lite", &[]),
        ];

        // 1. Model rename fallback preserving compatible `Max` effort (even though ModelInfo.meta
        //    has no `"reasoningEffort"` default key).
        let mut ms_rename = SessionModelState::new("mock/m-pro", catalog.clone());
        ms_rename.current_effort = Some(ReasoningEffort::Max);
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid_a.0.to_string(),
                RuntimeEvent::ModelsUpdated(ms_rename),
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id_a].session.models.current,
            Some(ModelId::new("mock/m-pro"))
        );
        assert_eq!(
            app.agents[&id_a].session.models.reasoning_effort,
            Some(ReasoningEffort::Max)
        );
        // Peer tab B must remain completely untouched!
        assert_eq!(
            app.agents[&id_b].session.models.current,
            Some(ModelId::new("peer/stay-model"))
        );
        assert_eq!(
            app.agents[&id_b].session.models.reasoning_effort,
            Some(ReasoningEffort::Low)
        );

        // 2. EffortUnsupported clears effort to `None` on unchanged model `mock/m-pro`.
        let mut ms_effort_cleared = SessionModelState::new("mock/m-pro", catalog.clone());
        ms_effort_cleared.current_effort = None;
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid_a.0.to_string(),
                RuntimeEvent::ModelsUpdated(ms_effort_cleared),
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id_a].session.models.current,
            Some(ModelId::new("mock/m-pro"))
        );
        assert_eq!(app.agents[&id_a].session.models.reasoning_effort, None);

        // 3. Switch between two available models (`mock/m-pro` -> `mock/m-default` + `Low`)
        //    even though `mock/m-pro` remains in `available`.
        let mut ms_switch = SessionModelState::new("mock/m-default", catalog);
        ms_switch.current_effort = Some(ReasoningEffort::Low);
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid_a.0.to_string(),
                RuntimeEvent::ModelsUpdated(ms_switch),
            ),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id_a].session.models.current,
            Some(ModelId::new("mock/m-default"))
        );
        assert_eq!(
            app.agents[&id_a].session.models.reasoning_effort,
            Some(ReasoningEffort::Low)
        );
        // Peer tab B still isolated.
        assert_eq!(
            app.agents[&id_b].session.models.current,
            Some(ModelId::new("peer/stay-model"))
        );
        assert_eq!(
            app.agents[&id_b].session.models.reasoning_effort,
            Some(ReasoningEffort::Low)
        );

        // 4. Unscoped global catalog reload with narrowed reasoning efforts clears removed tier
        //    while preserving valid model/effort on other tabs.
        let narrowed_catalog = vec![
            make_model("mock/m-default", &[ReasoningEffort::High]),
            make_model("peer/stay-model", &[ReasoningEffort::Low, ReasoningEffort::High]),
        ];
        let ms_global = SessionModelState::new("mock/m-default", narrowed_catalog);
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::global(RuntimeEvent::ModelsUpdated(ms_global)),
            &mut app,
        ));
        assert_eq!(
            app.agents[&id_a].session.models.reasoning_effort, None,
            "removed tier `low` must be cleared on unscoped catalog shrink"
        );
        assert_eq!(
            app.agents[&id_b].session.models.reasoning_effort,
            Some(ReasoningEffort::Low),
            "still-supported tier `low` must be preserved on peer tab"
        );
    }

    #[test]
    fn optimistic_echo_retires_on_direct_accept_and_parked_send_now_fires_on_queue_updated() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Start a foreground running turn.
        app.agents
            .get_mut(&id)
            .unwrap()
            .adopt_running_prompt("turn-1-pid".into());
        assert!(app.agents[&id].session.state.is_turn_running());

        // 1. Busy plain prompt routes via immediate_server_send -> optimistic echo + parked Send-Now.
        let effects = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SendPrompt("steer me fast".into()),
            &mut app,
        );
        let queued_pid = match effects.as_slice() {
            [Effect::SendPrompt { prompt_id, text, .. }] if text == "steer me fast" => {
                prompt_id.clone()
            }
            other => panic!("expected immediate Effect::SendPrompt, got: {other:?}"),
        };
        assert!(app.agents[&id].session.server_queue.is_unconfirmed(&queued_pid));
        assert_eq!(app.agents[&id].session.server_queue.len(), 1);

        // User triggers Send now on the unconfirmed optimistic echo before QueueUpdated arrives.
        let mut side_effects = Vec::new();
        app.agents.get_mut(&id).unwrap().sync_queue_pane();
        let row_id = app.agents[&id].queue.entry_ids()[0];
        let _ = app
            .agents
            .get_mut(&id)
            .unwrap()
            .force_interject_queue_row(row_id, &mut side_effects);

        // Confirming QueueUpdated arrives with matching client prompt_id -> clears echo AND emits QueueInterject!
        app.pending_effects.clear();
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::QueueUpdated(vec![grow_runtime::queue::DraftQueueItem {
                    id: queued_pid.clone(),
                    version: 1,
                    text: "steer me fast".into(),
                    attachments: Vec::new(),
                    skill_information: None,
                    held_by_edit_id: None,
                }]),
            ),
            &mut app,
        ));
        assert!(!app.agents[&id].session.server_queue.is_unconfirmed(&queued_pid));
        assert_eq!(
            app.agents[&id].session.server_queue.unconfirmed_count(),
            0,
            "confirmed item must be cleared from unconfirmed_ids"
        );
        assert!(
            app.pending_effects.iter().any(|e| matches!(
                e,
                Effect::QueueInterject {
                    id,
                    expected_version: 1,
                    ..
                } if id == &queued_pid
            )),
            "parked Send-Now must auto-dispatch Effect::QueueInterject on confirmation: {:?}",
            app.pending_effects
        );

        // 2. P0-1 TOCTOU race: immediate_server_send lands after turn ended, backend sends
        //    UserPromptAccepted(message_id = Some(pid)) + QueueUpdated([]).
        app.agents.get_mut(&id).unwrap().session.server_queue.clear();
        let effects2 = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SendPrompt("race prompt".into()),
            &mut app,
        );
        let race_pid = match effects2.as_slice() {
            [Effect::SendPrompt { prompt_id, .. }] => prompt_id.clone(),
            other => panic!("expected immediate Effect::SendPrompt, got: {other:?}"),
        };
        assert_eq!(app.agents[&id].session.server_queue.len(), 1);

        // Turn 1 completes, then direct submit emits UserPromptAccepted + QueueUpdated([]).
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "main".into(),
                    turn_id: "t1".into(),
                    prompt_id: Some("turn-1-pid".into()),
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        ));
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::UserPromptAccepted {
                    conversation_id: "main".into(),
                    message_id: Some(race_pid.clone()),
                    text: "race prompt".into(),
                    is_interjection: false,
                },
            ),
            &mut app,
        ));
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::QueueUpdated(Vec::new()),
            ),
            &mut app,
        ));

        assert!(
            app.agents[&id].session.server_queue.is_empty(),
            "optimistic echo must not remain stuck in server_queue after direct submit (P0-1)"
        );
        assert_eq!(
            app.agents[&id].session.server_queue.unconfirmed_count(),
            0,
            "unconfirmed_ids must be empty after retirement"
        );
        let user_bubbles = app.agents[&id]
            .scrollback
            .iter_entries()
            .filter(|(_, e)| {
                matches!(&e.block, RenderBlock::UserPrompt(u) if u.text == "race prompt")
            })
            .count();
        assert_eq!(
            user_bubbles, 1,
            "direct submit after TOCTOU race must render UserPrompt bubble once"
        );

        // Subsequent idle prompt must take normal local drain (TurnSubmitting, empty server_queue),
        // NOT be trapped in a self-sustaining immediate_server_send loop!
        let idle_effects = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SendPrompt("next idle prompt".into()),
            &mut app,
        );
        assert!(matches!(
            idle_effects.as_slice(),
            [Effect::SendPrompt { text, .. }] if text == "next idle prompt"
        ));
        assert!(app.agents[&id].session.state.is_turn_submitting());
        assert!(app.agents[&id].session.server_queue.is_empty());
    }

    #[test]
    fn terminal_events_enforce_first_wins_no_idle_resurrection_and_protect_submitting() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        let count_worked_for = |app: &AppView| -> usize {
            app.agents[&id]
                .scrollback
                .iter_entries()
                .filter(|(_, e)| {
                    matches!(
                        &e.block,
                        RenderBlock::SessionEvent(se)
                            if matches!(se.event, crate::scrollback::blocks::SessionEvent::TurnCompleted { .. })
                    )
                })
                .count()
        };

        // 1. Duplicate/late TurnCompleted while Idle MUST NOT resurrect and print "Worked for 0.0s".
        assert!(app.agents[&id].session.state.is_idle());
        let _ = handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "main".into(),
                    turn_id: "stale-turn".into(),
                    prompt_id: Some("stale-pid".into()),
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        );
        assert!(app.agents[&id].session.state.is_idle());
        assert_eq!(count_worked_for(&app), 0);

        // 2. While TurnSubmitting(p_new), an older/wake TurnCompleted MUST NOT kill p_new!
        let send_effects = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SendPrompt("new foreground prompt".into()),
            &mut app,
        );
        let p_new = match send_effects.as_slice() {
            [Effect::SendPrompt { prompt_id, .. }] => prompt_id.clone(),
            other => panic!("expected local SendPrompt, got: {other:?}"),
        };
        assert!(app.agents[&id].session.state.is_turn_submitting());

        let _ = handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "main".into(),
                    turn_id: "old-turn-0".into(),
                    prompt_id: Some("old-pid-0".into()),
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        );
        let _ = handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "main".into(),
                    turn_id: "wake-turn-0".into(),
                    prompt_id: None,
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        );
        assert!(
            app.agents[&id].session.state.is_turn_submitting(),
            "unrelated TurnCompleted must not kill TurnSubmitting"
        );
        assert_eq!(
            app.agents[&id].session.current_prompt_id.as_deref(),
            Some(p_new.as_str())
        );
        assert_eq!(count_worked_for(&app), 0);

        // 3. Matching TurnStarted -> TurnCompleted finalizes EXACTLY ONCE; duplicate is ignored.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "main".into(),
                    turn_id: "solaris-t-new".into(),
                    prompt_id: Some(p_new.clone()),
                },
            ),
            &mut app,
        ));
        assert!(app.agents[&id].session.state.is_turn_running());

        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "main".into(),
                    turn_id: "solaris-t-new".into(),
                    prompt_id: Some(p_new.clone()),
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        ));
        assert!(app.agents[&id].session.state.is_idle());
        assert_eq!(count_worked_for(&app), 1);

        // Replay the same TurnCompleted -> still exactly 1 marker!
        let _ = handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnCompleted {
                    conversation_id: "main".into(),
                    turn_id: "solaris-t-new".into(),
                    prompt_id: Some(p_new),
                    usage: grow_runtime::types::PromptUsage::default(),
                    structured_output: None,
                },
            ),
            &mut app,
        );
        assert_eq!(count_worked_for(&app), 1);
    }

    #[test]
    fn queue_hold_edit_confirms_without_version_mismatch_and_allows_save() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Populate a server-queued item at version 1 and focus the Queue pane.
        let item = grow_runtime::queue::DraftQueueItem {
            id: "srv-edit-1".into(),
            version: 1,
            text: "original queued text".into(),
            attachments: Vec::new(),
            skill_information: None,
            held_by_edit_id: None,
        };
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(sid.0.to_string(), RuntimeEvent::QueueUpdated(vec![item])),
            &mut app,
        ));
        let mut toggle_effects = Vec::new();
        app.agents
            .get_mut(&id)
            .unwrap()
            .toggle_queue_pane(&mut toggle_effects);
        assert!(app.agents[&id].queue.is_visible());

        // Enter edit mode via real QueuePane 'e' keypress -> emits Effect::QueueHoldEdit { expected_version: 1 }.
        let row_id = app.agents[&id].queue.entry_ids()[0];
        app.agents
            .get_mut(&id)
            .unwrap()
            .queue
            .list_state
            .select_by_id(row_id);
        let mut hold_effects = Vec::new();
        let key_e = crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('e'),
            crossterm::event::KeyModifiers::NONE,
        );
        let registry = crate::actions::ActionRegistry::defaults();
        let _ = app
            .agents
            .get_mut(&id)
            .unwrap()
            .handle_queue_key(&key_e, &registry, &mut hold_effects);
        let (edit_id, binding_epoch) = match hold_effects.as_slice() {
            [Effect::QueueHoldEdit {
                id: item_id,
                expected_version: 1,
                edit_id,
                binding_epoch,
                ..
            }] if item_id == "srv-edit-1" => (edit_id.clone(), *binding_epoch),
            other => panic!("expected Effect::QueueHoldEdit v1, got: {other:?}"),
        };

        // Backend confirms hold at real item content revision `1` (P1-1 fix).
        let follow_effects = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::TaskComplete(crate::app::actions::TaskResult::QueueControlResolved {
                agent_id: id,
                session_id: sid.clone(),
                binding_epoch,
                operation: crate::app::actions::QueueControlOperation::Hold,
                id: "srv-edit-1".into(),
                expected_version: 1,
                edit_id: Some(edit_id.clone()),
                result: Ok(crate::app::actions::QueueControlWire {
                    applied: true,
                    version: Some(1),
                    reason: None,
                }),
            }),
            &mut app,
        );
        assert!(
            !follow_effects
                .iter()
                .any(|e| matches!(e, Effect::QueueReleaseEdit { .. })),
            "confirmed hold must not release edit lock: {follow_effects:?}"
        );
        assert!(
            matches!(
                app.agents[&id].prompt_mode,
                crate::app::agent_view::PromptMode::EditingQueued {
                    server_id: Some(ref s),
                    ..
                } if s == "srv-edit-1"
            ),
            "hold confirmation must enter EditingQueued mode"
        );
        assert_eq!(app.agents[&id].prompt.text(), "original queued text");
    }

    fn test_runtime_snapshot(sid: &str) -> grow_runtime::SessionRuntimeSnapshot {
        grow_runtime::SessionRuntimeSnapshot {
            session_id: sid.to_owned(),
            title: "Test".into(),
            manual_title: false,
            cwd: PathBuf::from("/tmp"),
            worktree_path: None,
            behavior: tools::types::BehaviorId::Normal,
            behavior_availability: None,
            permission_mode: grow_runtime::PermissionMode::Ask,
            agent_name: "grow".into(),
            model_state: grow_runtime::types::SessionModelState::new("test/m", Vec::new()),
            context: grow_runtime::types::ContextInfo::default(),
            usage: grow_runtime::types::PromptUsage::default(),
            active_headline: None,
            task_board_rev: None,
            todos: Vec::new(),
            goal: None,
            draft_queue: Vec::new(),
            scheduled_tasks: Vec::new(),
            background_tasks: Vec::new(),
            subagents: Vec::new(),
            available_tools: Vec::new(),
            safe_points: Vec::new(),
            history: grow_runtime::HistoryMeta::default(),
        }
    }

    #[test]
    fn server_queue_projection_partial_confirm_failure_and_rewind_snapshot() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        app.agents
            .get_mut(&id)
            .unwrap()
            .adopt_running_prompt("turn-1-pid".into());

        // Queue two plain prompts while turn is active -> both are unconfirmed optimistic echoes.
        let eff1 = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SendPrompt("first queued".into()),
            &mut app,
        );
        let p1 = match eff1.as_slice() {
            [Effect::SendPrompt { prompt_id, .. }] => prompt_id.clone(),
            other => panic!("expected Effect::SendPrompt for p1, got: {other:?}"),
        };
        let eff2 = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::SendPrompt("second queued".into()),
            &mut app,
        );
        let p2 = match eff2.as_slice() {
            [Effect::SendPrompt { prompt_id, .. }] => prompt_id.clone(),
            other => panic!("expected Effect::SendPrompt for p2, got: {other:?}"),
        };
        assert_eq!(app.agents[&id].session.server_queue.len(), 2);
        assert_eq!(app.agents[&id].session.server_queue.unconfirmed_count(), 2);

        // User triggers Send-Now on P1 before confirmation -> parks under P1.
        app.agents.get_mut(&id).unwrap().sync_queue_pane();
        let row_p1 = app.agents[&id].queue.entry_ids()[0];
        let _ = app
            .agents
            .get_mut(&id)
            .unwrap()
            .force_interject_queue_row(row_p1, &mut Vec::new());

        // Partial QueueUpdated confirms P1 only -> P1 confirmed + QueueInterject emitted,
        // while P2 remains preserved as unconfirmed at the tail.
        app.pending_effects.clear();
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::QueueUpdated(vec![grow_runtime::queue::DraftQueueItem {
                    id: p1.clone(),
                    version: 1,
                    text: "first queued".into(),
                    attachments: Vec::new(),
                    skill_information: None,
                    held_by_edit_id: None,
                }]),
            ),
            &mut app,
        ));
        assert_eq!(app.agents[&id].session.server_queue.len(), 2);
        assert!(!app.agents[&id].session.server_queue.is_unconfirmed(&p1));
        assert!(app.agents[&id].session.server_queue.is_unconfirmed(&p2));
        assert_eq!(app.agents[&id].session.server_queue.items()[0].id, p1);
        assert_eq!(app.agents[&id].session.server_queue.items()[1].id, p2);
        assert!(
            app.pending_effects.iter().any(|e| matches!(
                e,
                Effect::QueueInterject {
                    id,
                    expected_version: 1,
                    ..
                } if id == &p1
            )),
            "partial confirmation must fire parked Send-Now for P1: {:?}",
            app.pending_effects
        );

        // P2 submission fails (e.g., UserPromptSubmit hook deny) -> retires P2 and syncs QueuePane.
        let _ = crate::app::root::dispatch::dispatch(
            crate::app::actions::Action::TaskComplete(
                crate::app::actions::TaskResult::PromptResponse {
                    agent_id: id,
                    result: Err("Prompt blocked by UserPromptSubmit hook".into()),
                    http_status: None,
                    prompt_id: Some(p2.clone()),
                },
            ),
            &mut app,
        );
        assert_eq!(app.agents[&id].session.server_queue.len(), 1);
        assert!(!app.agents[&id].session.server_queue.contains(&p2));
        assert_eq!(app.agents[&id].session.server_queue.unconfirmed_count(), 0);
        assert_eq!(app.agents[&id].queue.entry_ids().len(), 1);
        assert!(
            app.agents[&id]
                .toast
                .as_ref()
                .is_some_and(|(t, _)| t.message.contains("Couldn't submit queued prompt"))
        );

        // Authoritative /rewind Snapshot with empty draft_queue clears remaining queue cleanly.
        let mut snap = test_runtime_snapshot(sid.0.as_ref());
        snap.draft_queue.clear();
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::Snapshot(Box::new(snap)),
            ),
            &mut app,
        ));
        assert!(app.agents[&id].session.server_queue.is_empty());
        assert_eq!(app.agents[&id].queue.entry_ids().len(), 0);
    }

    #[test]
    fn live_snapshot_settles_stuck_child_view_and_emits_root_reconcile_effect() {
        let mut app = crate::app::root::dispatch::tests::test_app_with_agent();
        let id = AgentId(0);
        let sid = app.agents[&id].session.session_id.clone().unwrap();

        // Populate scrollback so live Snapshot takes the `same_session && !replay` path.
        app.agents
            .get_mut(&id)
            .unwrap()
            .scrollback
            .push_block(RenderBlock::user_prompt("hello"));
        app.agents
            .get_mut(&id)
            .unwrap()
            .adopt_running_prompt("root-pid-1".into());
        let expected_epoch = app.agents[&id].session_binding_epoch;

        // Start a child subagent turn so its view is busy.
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::TurnStarted {
                    conversation_id: "conv_child_stuck".into(),
                    turn_id: "t-child-1".into(),
                    prompt_id: None,
                },
            ),
            &mut app,
        ));
        assert!(
            app.agents[&id].subagent_views["conv_child_stuck"]
                .session
                .state
                .is_busy()
        );

        // Live slow-observer Snapshot arrives with child lifecycle == "completed".
        app.pending_effects.clear();
        let mut snap = test_runtime_snapshot(sid.0.as_ref());
        snap.subagents.push(grow_runtime::events::SubagentEntry {
            conversation_id: "conv_child_stuck".into(),
            parent_id: Some("main".into()),
            profile_id: "agent:researcher".into(),
            lifecycle: "completed".into(),
            phase: None,
            worktree_path: None,
            active_headline: None,
            description: Some("Inspect code".into()),
            initial_prompt: None,
            model: None,
            effort: None,
            task_board_rev: None,
            todos: Vec::new(),
        });
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::Snapshot(Box::new(snap)),
            ),
            &mut app,
        ));

        // 1. Stuck child view is immediately settled to Idle from the snapshot.
        assert!(
            app.agents[&id].subagent_views["conv_child_stuck"]
                .session
                .state
                .is_idle(),
            "authoritative snapshot with terminal lifecycle must settle stuck child view"
        );
        // 2. Root view emits a single binding-checked ReconcileTurnOnSnapshot effect.
        assert!(
            app.pending_effects.iter().any(|e| matches!(
                e,
                Effect::ReconcileTurnOnSnapshot {
                    agent_id,
                    session_id,
                    binding_epoch,
                    prompt_id,
                } if *agent_id == id
                    && session_id == &sid
                    && *binding_epoch == expected_epoch
                    && prompt_id.as_deref() == Some("root-pid-1")
            )),
            "live snapshot on open root turn must emit ReconcileTurnOnSnapshot: {:?}",
            app.pending_effects
        );

        // 3. When root is Idle, live Snapshot emits no ReconcileTurnOnSnapshot effect.
        app.agents
            .get_mut(&id)
            .unwrap()
            .session
            .state = AgentState::Idle;
        app.agents.get_mut(&id).unwrap().session.current_prompt_id = None;
        app.pending_effects.clear();
        let snap_idle = test_runtime_snapshot(sid.0.as_ref());
        assert!(handle_runtime_event(
            RuntimeEventEnvelope::session(
                sid.0.to_string(),
                RuntimeEvent::Snapshot(Box::new(snap_idle)),
            ),
            &mut app,
        ));
        assert!(
            !app.pending_effects
                .iter()
                .any(|e| matches!(e, Effect::ReconcileTurnOnSnapshot { .. })),
            "idle root view must not emit ReconcileTurnOnSnapshot"
        );
    }
}
