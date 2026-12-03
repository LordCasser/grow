//! Viewport-boundary pagination hook for `AgentView`.
//!
//! When the user scrolls to the top or bottom edge of a partially loaded
//! [`HistoryWindow`], emits [`Effect::ReadHistoryPage`] (`Before` / `After`)
//! so older or newer pages project off the UI thread and merge without
//! viewport jump.

use grow_runtime::events::{DEFAULT_HISTORY_PAGE_LIMIT, HistoryPageQuery};

use super::AgentView;
use crate::app::actions::Effect;

/// Lines from the top of the current scrollback window that trigger an older page fetch.
const TOP_BOUNDARY_THRESHOLD_LINES: usize = 6;

impl AgentView {
    pub(crate) fn request_history_at_viewport_boundary(
        &mut self,
        forward: bool,
        effects: &mut Vec<Effect>,
    ) {
        if self.history_page_request.is_some() {
            return;
        }
        let (oldest_index, newest_index, has_older, has_newer) = self.history_window_bounds();
        if !forward {
            if has_older
                && self.scrollback.scroll_offset() <= TOP_BOUNDARY_THRESHOLD_LINES
                && let Some(before_index) = oldest_index
            {
                self.request_history_page(
                    HistoryPageQuery::Before {
                        before_index,
                        limit: DEFAULT_HISTORY_PAGE_LIMIT,
                    },
                    effects,
                );
            }
        } else if has_newer
            && !self.scrollback.has_content_below()
            && let Some(after_index) = newest_index
        {
            self.request_history_page(
                HistoryPageQuery::After {
                    after_index,
                    limit: DEFAULT_HISTORY_PAGE_LIMIT,
                },
                effects,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use grow_runtime::events::{HistoryMeta, HistoryPageQuery, TranscriptMessage};

    use crate::app::actions::{Effect, ProjectedHistoryPage};
    use crate::app::root::AppView;
    use crate::app::session::AgentId;
    use crate::event_model;
    use crate::transcript_projection::TranscriptProjection;

    #[test]
    fn viewport_boundary_emits_no_paging_effects_when_fully_resident() {
        let mut app = AppView::test_app_with_agent();
        let agent = app.agents.get_mut(&AgentId(0)).unwrap();
        let mut effects = Vec::new();
        agent.request_history_at_viewport_boundary(false, &mut effects);
        agent.request_history_at_viewport_boundary(true, &mut effects);
        assert!(effects.is_empty());
    }

    #[test]
    fn viewport_boundary_emits_before_and_after_when_window_is_partial() {
        let mut app = AppView::test_app_with_agent();
        let agent = app.agents.get_mut(&AgentId(0)).unwrap();
        let sid = event_model::SessionId::new("boundary-session");
        agent.session.session_id = Some(sid.clone());
        agent.arm_history_load_with_meta(HistoryMeta {
            total_messages: 20,
            total_turns: 10,
            latest_index: Some(19),
        });
        let mut init_effects = Vec::new();
        assert!(agent.request_latest_history_page(&mut init_effects));
        let (generation, req_id, query) = match &init_effects[0] {
            Effect::ReadHistoryPage {
                generation,
                request_id,
                query,
                ..
            } => (*generation, *request_id, *query),
            other => panic!("unexpected {other:?}"),
        };
        let page_msgs = vec![TranscriptMessage {
            index: 10,
            role: "user".into(),
            text: "mid prompt".into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: None,
        }];
        let proj = TranscriptProjection::from_messages(&page_msgs);
        agent.apply_history_page_loaded(
            &sid,
            generation,
            req_id,
            query,
            Ok(Box::new(ProjectedHistoryPage {
                scrollback: proj.scrollback,
                total_messages: 20,
                oldest_index: Some(10),
                newest_index: Some(15),
                has_older: true,
                has_newer: true,
                turn_message_indices: vec![10],
                message_count: 1,
            })),
        );

        // At top (scroll_offset == 0) with has_older -> emits Before(10)!
        let mut up_effects = Vec::new();
        agent.request_history_at_viewport_boundary(false, &mut up_effects);
        assert!(matches!(
            up_effects.as_slice(),
            [Effect::ReadHistoryPage {
                query: HistoryPageQuery::Before { before_index: 10, .. },
                ..
            }]
        ));

        // Clear in-flight request; at bottom (!has_content_below) with has_newer -> emits After(15)!
        agent.history_page_request = None;
        let mut down_effects = Vec::new();
        agent.request_history_at_viewport_boundary(true, &mut down_effects);
        assert!(matches!(
            down_effects.as_slice(),
            [Effect::ReadHistoryPage {
                query: HistoryPageQuery::After { after_index: 15, .. },
                ..
            }]
        ));
    }
}
