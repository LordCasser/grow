//! Pure display state for the normal status/task widgets during offline replay.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::app::session::{BgTaskState, GoalDisplayState, ScheduledTaskInfo};
use crate::app::subagent::SubagentInfo;
use crate::motion::FrameStamp;

pub(crate) struct RecordedSurfaces {
    pub bg_tasks: BTreeMap<String, BgTaskState>,
    pub subagents: HashMap<String, SubagentInfo>,
    pub scheduled: HashMap<String, ScheduledTaskInfo>,
    pub goal: Option<GoalDisplayState>,
    pub total_tokens: Option<u64>,
    pub turn_started_ms: Option<u64>,
    pub turn_active: bool,
    origin: Instant,
    first_ms: Option<u64>,
    last_ms: Option<u64>,
}

impl Default for RecordedSurfaces {
    fn default() -> Self {
        Self {
            bg_tasks: BTreeMap::new(),
            subagents: HashMap::new(),
            scheduled: HashMap::new(),
            goal: None,
            total_tokens: None,
            turn_started_ms: None,
            turn_active: false,
            origin: Instant::now(),
            first_ms: None,
            last_ms: None,
        }
    }
}

impl RecordedSurfaces {
    pub fn observe_time(&mut self, at: Option<u64>) {
        if let Some(at) = at {
            self.first_ms.get_or_insert(at);
            self.last_ms = Some(self.last_ms.map_or(at, |last| last.max(at)));
        }
    }

    pub fn frame(&self, source_ms: Option<u64>, finished: bool) -> FrameStamp {
        let at = if finished {
            self.last_ms
        } else {
            source_ms.or(self.last_ms)
        };
        let elapsed = Duration::from_millis(
            at.zip(self.first_ms)
                .map_or(0, |(at, first)| at.saturating_sub(first)),
        );
        let wall = at
            .and_then(|at| UNIX_EPOCH.checked_add(Duration::from_millis(at)))
            .unwrap_or(UNIX_EPOCH);
        FrameStamp::at_virtual(self.origin, elapsed, wall)
    }

    pub fn record_subagent_spawned(
        &mut self,
        subagent_id: &str,
        child_session_id: &str,
        description: &str,
        subagent_type: &str,
        model: Option<&str>,
    ) {
        let now = self.frame(self.last_ms, false).now();
        self.subagents
            .entry(child_session_id.to_owned())
            .or_insert_with(|| SubagentInfo {
                subagent_id: Arc::from(subagent_id),
                child_session_id: Arc::from(child_session_id),
                parent_id: None,
                description: Arc::from(description),
                subagent_type: Arc::from(subagent_type),
                model: model.map(Arc::from),
                reasoning_effort: None,
                context_source: None,
                resumed_from: None,
                capability_mode: None,
                permission_mode: None,
                effective_permission_mode: None,
                context_normalized: false,
                parent_prompt_id: None,
                started_at: now,
                last_progress_at: now,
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
            });
    }

    #[cfg(test)]
    pub fn record_subagent_finished(
        &mut self,
        child_session_id: &str,
        status: &str,
        duration_ms: u64,
        error: Option<&str>,
    ) {
        let now = self.frame(self.last_ms, false).now();
        if let Some(info) = self.subagents.get_mut(child_session_id) {
            info.finished = true;
            info.status = Some(Arc::from(status));
            info.error = error.map(Arc::from);
            info.duration_ms = Some(duration_ms);
            info.last_progress_at = now;
        }
    }
}
