//! Full-catalog timeline rail projection and jump-to-turn navigation for `AgentView`.
//!
//! When a session is loaded with paginated history, `Effect::ReadHistoryTimeline`
//! fetches the lightweight turn catalog (`TimelineCatalogEntry` list) off-thread
//! so the timeline rail displays global turn ticks and hover previews across the
//! entire session. Clicking a tick inside the resident window jumps locally;
//! clicking a tick outside the resident window dispatches `HistoryPageQuery::Around`.

use grow_runtime::events::{HistoryPageQuery, TimelineCatalogEntry};

use super::AgentView;
use crate::app::actions::Effect;
use crate::app::root::{ActiveView, AppView};
use crate::event_model;
use crate::views::timeline::{RailViewport, TimelineHit};

const AROUND_JUMP_BEFORE: usize = 20;
const AROUND_JUMP_AFTER: usize = 30;

#[derive(Debug, Default)]
pub(super) struct HistoryTimeline {
    generation: u64,
    entries: Vec<TimelineCatalogEntry>,
    loading: bool,
    loaded: bool,
}

impl HistoryTimeline {
    fn retire(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entries.clear();
        self.loading = false;
        self.loaded = false;
    }
}

impl AgentView {
    pub(in crate::app) fn retire_history_timeline(&mut self) {
        self.history_timeline.retire();
    }

    pub(in crate::app) fn suppress_timeline_jump(&mut self, _effects: &mut Vec<Effect>) {}

    pub(in crate::app) fn resume_history_timeline_reads(&mut self) {}

    /// Return the global catalog turn count when a paginated transcript has a
    /// loaded catalog larger than (or distinct from) the resident scrollback window.
    pub(in crate::app) fn global_timeline_total(&self) -> Option<u64> {
        let (_, _, has_older, has_newer) = self.history_window_bounds();
        if self.history_timeline.loaded
            && !self.history_timeline.entries.is_empty()
            && (self.history_is_partial || has_older || has_newer)
        {
            Some(self.history_timeline.entries.len() as u64)
        } else {
            None
        }
    }

    pub(in crate::app) fn timeline_rail_count(&self, _show_timeline: bool) -> u64 {
        if let Some(total) = self.global_timeline_total() {
            total
        } else {
            self.scrollback.turn_count() as u64
        }
    }

    pub(in crate::app) fn global_rail_viewport(&self, _catalog_total: u64) -> RailViewport {
        let (_, _, _, has_newer) = self.history_window_bounds();
        let active_local = self.scrollback.active_turn_for_viewport();
        let map_local_to_global = |local_turn: usize| -> u64 {
            if let Some(&msg_idx) = self.history_window.turn_message_indices.get(local_turn)
                && let Some(entry) = self
                    .history_timeline
                    .entries
                    .iter()
                    .find(|e| e.message_index == msg_idx)
            {
                return entry.ordinal;
            }
            local_turn as u64
        };
        let active = active_local.map(map_local_to_global);
        let up_target = active
            .and_then(|a| a.checked_sub(1))
            .or_else(|| self.scrollback.turn_above_viewport_top().map(map_local_to_global));
        let total_global = self
            .global_timeline_total()
            .unwrap_or(self.scrollback.turn_count() as u64);
        let down_target = active
            .and_then(|a| (a + 1 < total_global).then_some(a + 1))
            .or_else(|| self.scrollback.turn_below_viewport_top().map(map_local_to_global));

        RailViewport {
            active,
            up_target,
            down_target,
            at_bottom: !self.scrollback.has_content_below() && !has_newer,
            down_returns_live: has_newer,
        }
    }

    pub(crate) fn timeline_hover_text(&self, ordinal: u64) -> Option<String> {
        if self.history_timeline.loaded
            && let Some(entry) = self.history_timeline.entries.get(ordinal as usize)
        {
            return Some(entry.preview.clone());
        }
        let turn_idx = usize::try_from(ordinal).ok()?;
        self.scrollback.turn_preview(turn_idx)
    }

    pub(in crate::app) fn ensure_history_timeline(&mut self, effects: &mut Vec<Effect>) {
        let (_, _, has_older, has_newer) = self.history_window_bounds();
        if self.history_timeline.loaded
            || self.history_timeline.loading
            || self.history_window.total_messages == 0
            || (!self.history_is_partial && !has_older && !has_newer)
        {
            return;
        }
        let Some(session_id) = self.session.session_id.clone() else {
            return;
        };
        self.history_timeline.loading = true;
        effects.push(Effect::ReadHistoryTimeline {
            agent_id: self.session.id,
            session_id,
            conversation_id: "main".to_owned(),
            generation: self.history_timeline.generation,
        });
    }

    pub(in crate::app) fn apply_history_timeline_loaded(
        &mut self,
        session_id: &event_model::SessionId,
        generation: u64,
        result: Result<Vec<TimelineCatalogEntry>, String>,
    ) {
        if self.session.session_id.as_ref() != Some(session_id)
            || self.history_timeline.generation != generation
        {
            return;
        }
        self.history_timeline.loading = false;
        match result {
            Ok(entries) => {
                self.history_timeline.entries = entries;
                self.history_timeline.loaded = true;
            }
            Err(err) => {
                tracing::warn!(
                    session_id = %session_id.0,
                    error = %err,
                    "failed to load history timeline catalog"
                );
            }
        }
    }

    pub(in crate::app) fn activate_timeline_hit(
        &mut self,
        hit: TimelineHit,
        effects: &mut Vec<Effect>,
    ) {
        if self.history_timeline.loaded && !self.history_timeline.entries.is_empty() {
            let target_ordinal = match hit {
                TimelineHit::Tick(ordinal) => Some(ordinal),
                TimelineHit::Up => {
                    let vp = self.global_rail_viewport(self.history_timeline.entries.len() as u64);
                    vp.up_target
                }
                TimelineHit::Down => {
                    let vp = self.global_rail_viewport(self.history_timeline.entries.len() as u64);
                    vp.down_target
                }
            };
            if let Some(ord) = target_ordinal
                && let Some(entry) = self.history_timeline.entries.get(ord as usize)
            {
                let msg_idx = entry.message_index;
                if let Some(local_turn_idx) = self.local_turn_index_for_message(msg_idx) {
                    self.scrollback.jump_to_turn(local_turn_idx);
                    return;
                }
                // Target turn lies outside the currently loaded window -> fetch an Around window!
                let _ = self.request_history_page(
                    HistoryPageQuery::Around {
                        target_index: msg_idx,
                        before: AROUND_JUMP_BEFORE,
                        after: AROUND_JUMP_AFTER,
                    },
                    effects,
                );
                return;
            }
        }

        let target = match hit {
            TimelineHit::Tick(ordinal) => usize::try_from(ordinal).ok(),
            TimelineHit::Up => self.scrollback.turn_above_viewport_top(),
            TimelineHit::Down => self.scrollback.turn_below_viewport_top(),
        };
        if let Some(turn_idx) = target {
            self.scrollback.jump_to_turn(turn_idx);
        } else if matches!(hit, TimelineHit::Down) {
            self.scrollback.goto_bottom();
        }
    }
}

#[cfg(test)]
pub(in crate::app) fn visible_history_session(app: &AppView) -> Option<event_model::SessionId> {
    let ActiveView::Agent(id) = app.active_view else {
        return None;
    };
    let agent = app.agents.get(&id)?;
    if let Some(child_sid) = agent.active_subagent.as_deref()
        && let Some(child) = agent.subagent_views.get(child_sid)
    {
        return child.session.session_id.clone();
    }
    agent.session.session_id.clone()
}

pub(in crate::app) fn ensure_visible_history_timeline(app: &mut AppView) -> Vec<Effect> {
    let ActiveView::Agent(id) = app.active_view else {
        return Vec::new();
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return Vec::new();
    };
    let mut effects = Vec::new();
    agent.ensure_history_timeline(&mut effects);
    effects
}

pub(in crate::app) fn resume_visible_history_timeline(app: &mut AppView) {
    let ActiveView::Agent(id) = app.active_view else {
        return;
    };
    let Some(agent) = app.agents.get_mut(&id) else {
        return;
    };
    if let Some(child_sid) = agent.active_subagent.clone()
        && let Some(child) = agent.subagent_views.get_mut(&child_sid)
    {
        child.resume_history_timeline_reads();
        return;
    }
    agent.resume_history_timeline_reads();
}

#[cfg(test)]
impl crate::app::root::AppView {
    /// The shared fixture lives in `root::tests`, not on `AppView`.
    /// Callers outside that module resolve it here.
    pub(crate) fn test_app_with_agent() -> Self {
        crate::app::root::tests::test_app_with_agent()
    }
}

#[cfg(test)]
mod tests {
    use grow_runtime::events::{HistoryMeta, HistoryPageQuery, TimelineCatalogEntry, TranscriptMessage};

    use super::*;
    use crate::app::actions::ProjectedHistoryPage;
    use crate::app::session::AgentId;
    use crate::transcript_projection::TranscriptProjection;

    #[test]
    fn resident_timeline_reads_turns_and_hover_previews_from_scrollback() {
        let mut app = AppView::test_app_with_agent();
        let id = AgentId(0);
        let sid = event_model::SessionId::new("timeline-session");
        {
            let agent = app.agents.get_mut(&id).unwrap();
            agent.session.session_id = Some(sid.clone());
            agent.project_transcript_messages(&[
                TranscriptMessage {
                    index: 0,
                    role: "user".into(),
                    text: "alpha prompt".into(),
                    reasoning: None,
                    images_count: 0,
                    tool_calls: Vec::new(),
                    synthetic: false,
                    created_at: None,
                },
                TranscriptMessage {
                    index: 1,
                    role: "assistant".into(),
                    text: "alpha reply".into(),
                    reasoning: None,
                    images_count: 0,
                    tool_calls: Vec::new(),
                    synthetic: false,
                    created_at: None,
                },
                TranscriptMessage {
                    index: 2,
                    role: "user".into(),
                    text: "beta prompt".into(),
                    reasoning: None,
                    images_count: 0,
                    tool_calls: Vec::new(),
                    synthetic: false,
                    created_at: None,
                },
            ]);
        }

        assert_eq!(visible_history_session(&app), Some(sid));
        let agent = &app.agents[&id];
        assert_eq!(agent.global_timeline_total(), None);
        assert_eq!(agent.timeline_rail_count(true), 2);
        assert_eq!(agent.timeline_hover_text(0).as_deref(), Some("alpha prompt"));
        assert_eq!(agent.timeline_hover_text(1).as_deref(), Some("beta prompt"));
    }

    #[test]
    fn partial_catalog_renders_global_ticks_and_jumps_via_around_for_unloaded_turn() {
        let mut app = AppView::test_app_with_agent();
        let id = AgentId(0);
        let sid = event_model::SessionId::new("timeline-partial");
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.session_id = Some(sid.clone());
        agent.arm_history_load_with_meta(HistoryMeta {
            total_messages: 100,
            total_turns: 50,
            latest_index: Some(99),
        });

        let mut effects = Vec::new();
        assert!(agent.request_latest_history_page(&mut effects));
        agent.ensure_history_timeline(&mut effects);
        assert!(effects.iter().any(|e| matches!(e, Effect::ReadHistoryTimeline { .. })));

        let (page_gen, req_id, query) = match &effects[0] {
            Effect::ReadHistoryPage {
                generation,
                request_id,
                query,
                ..
            } => (*generation, *request_id, *query),
            other => panic!("expected ReadHistoryPage, got {other:?}"),
        };
        let tl_gen = match &effects[1] {
            Effect::ReadHistoryTimeline { generation, .. } => *generation,
            other => panic!("expected ReadHistoryTimeline, got {other:?}"),
        };

        let recent_msgs = vec![TranscriptMessage {
            index: 98,
            role: "user".into(),
            text: "latest prompt".into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: None,
        }];
        let proj = TranscriptProjection::from_messages(&recent_msgs);
        agent.apply_history_page_loaded(
            &sid,
            page_gen,
            req_id,
            query,
            Ok(Box::new(ProjectedHistoryPage {
                scrollback: proj.scrollback,
                total_messages: 100,
                oldest_index: Some(98),
                newest_index: Some(99),
                has_older: true,
                has_newer: false,
                turn_message_indices: vec![98],
                message_count: 1,
            })),
        );
        agent.apply_history_timeline_loaded(
            &sid,
            tl_gen,
            Ok(vec![
                TimelineCatalogEntry {
                    ordinal: 0,
                    message_index: 0,
                    preview: "earliest turn".into(),
                    created_at: None,
                },
                TimelineCatalogEntry {
                    ordinal: 1,
                    message_index: 98,
                    preview: "latest prompt".into(),
                    created_at: None,
                },
            ]),
        );

        assert_eq!(agent.global_timeline_total(), Some(2));
        assert_eq!(agent.timeline_hover_text(0).as_deref(), Some("earliest turn"));

        // Clicking unloaded ordinal 0 dispatches HistoryPageQuery::Around { target_index: 0, .. }!
        let mut jump_effects = Vec::new();
        agent.activate_timeline_hit(TimelineHit::Tick(0), &mut jump_effects);
        assert!(matches!(
            jump_effects.as_slice(),
            [Effect::ReadHistoryPage {
                query: HistoryPageQuery::Around { target_index: 0, .. },
                ..
            }]
        ));
    }
}
