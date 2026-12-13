//! Virtual paginated history window for `AgentView`.
//!
//! Under `grow-runtime`, `SessionRuntimeSnapshot` delivers control metadata +
//! lightweight [`grow_runtime::HistoryMeta`] immediately while transcript pages
//! (`Latest` / `Before` / `After` / `Around`) are fetched and projected off the
//! UI thread (`spawn_blocking`) and merged into `AgentView.scrollback` while
//! preserving [`ScrollAnchor`] and any concurrent live tail rows.

use std::sync::Arc;

use grow_runtime::events::{
    DEFAULT_HISTORY_PAGE_LIMIT, DEFAULT_HISTORY_PAGE_MAX_BYTES, HistoryMeta, HistoryPageQuery,
};
#[cfg(test)]
use grow_runtime::events::TranscriptMessage;

use super::AgentView;
use crate::app::actions::{Effect, ProjectedHistoryPage};
use crate::event_model;
#[cfg(test)]
use crate::transcript_projection::TranscriptProjection;

#[derive(Debug, Clone, Default)]
pub(super) struct HistoryWindow {
    pub(super) projected_messages: usize,
    pub(super) total_messages: usize,
    pub(super) total_turns: usize,
    pub(super) prefix_entry_count: usize,
    pub(super) oldest_index: Option<u64>,
    pub(super) newest_index: Option<u64>,
    pub(super) has_older: bool,
    pub(super) has_newer: bool,
    /// Solaris message indices for non-synthetic user turns currently installed in the history
    /// prefix, aligned 1:1 with the leading turns in `scrollback`.
    pub(super) turn_message_indices: Vec<u64>,
}

impl AgentView {
    pub(in crate::app) fn retire_history_window(&mut self) {
        self.history_generation = self.history_generation.wrapping_add(1);
        self.history_window = HistoryWindow::default();
        self.history_cut = None;
        self.history_page_cursor = None;
        self.history_latest_pending = false;
        self.history_is_partial = false;
        self.history_page_request = None;
        self.history_page_viewer = None;
        self.retire_history_timeline();
    }

    pub(in crate::app) fn update_history_meta(&mut self, meta: HistoryMeta) {
        self.history_window.total_messages = meta.total_messages;
        self.history_window.total_turns = meta.total_turns;
    }

    pub(in crate::app) fn arm_history_load(&mut self, _cut: Option<String>) {
        self.retire_history_window();
    }

    /// Arm an off-thread paginated load using lightweight [`HistoryMeta`] from
    /// [`grow_runtime::SessionRuntimeSnapshot`]. Empty sessions skip paging completely.
    pub(in crate::app) fn arm_history_load_with_meta(&mut self, meta: HistoryMeta) {
        self.retire_history_window();
        self.history_window.total_messages = meta.total_messages;
        self.history_window.total_turns = meta.total_turns;
        if meta.total_messages > 0 {
            self.history_latest_pending = true;
            self.history_is_partial = meta.total_messages > DEFAULT_HISTORY_PAGE_LIMIT;
        }
    }

    pub(in crate::app) fn request_latest_history_page(&mut self, effects: &mut Vec<Effect>) -> bool {
        if !self.history_latest_pending {
            return false;
        }
        self.request_history_page(
            HistoryPageQuery::Latest {
                limit: DEFAULT_HISTORY_PAGE_LIMIT,
            },
            effects,
        )
    }

    pub(in crate::app) fn request_history_page(
        &mut self,
        query: HistoryPageQuery,
        effects: &mut Vec<Effect>,
    ) -> bool {
        if self.history_page_request.is_some() {
            return false;
        }
        let Some(session_id) = self.session.session_id.clone() else {
            return false;
        };
        self.history_page_request_seq = self.history_page_request_seq.wrapping_add(1).max(1);
        let request_id = self.history_page_request_seq;
        self.history_page_request = Some(request_id);
        effects.push(Effect::ReadHistoryPage {
            agent_id: self.session.id,
            session_id,
            conversation_id: self.history_conversation_id.clone(),
            generation: self.history_generation,
            request_id,
            query,
            max_bytes: Some(DEFAULT_HISTORY_PAGE_MAX_BYTES),
            appearance: Arc::new(self.scrollback.appearance().clone()),
            cwd: Some(self.session.cwd.clone()),
        });
        true
    }

    /// Merge an off-thread projected history page into `self.scrollback`, validating generation,
    /// request id, and session binding so stale/raced responses are dropped harmlessly.
    pub(in crate::app) fn apply_history_page_loaded(
        &mut self,
        session_id: &event_model::SessionId,
        generation: u64,
        request_id: u64,
        query: HistoryPageQuery,
        result: Result<Box<ProjectedHistoryPage>, String>,
    ) {
        if self.session.session_id.as_ref() != Some(session_id)
            || self.history_generation != generation
            || self.history_page_request != Some(request_id)
        {
            return;
        }
        self.history_page_request = None;
        self.history_latest_pending = false;

        let page = match result {
            Ok(page) => page,
            Err(err) => {
                tracing::warn!(
                    session_id = %session_id.0,
                    error = %err,
                    "failed to load history page"
                );
                return;
            }
        };

        let added_entries = page.scrollback.len();
        match query {
            HistoryPageQuery::Latest { .. } => {
                self.scrollback.replace_history_range(
                    page.scrollback,
                    0,
                    self.history_window.prefix_entry_count,
                );
                self.history_window.prefix_entry_count = added_entries;
                self.history_window.projected_messages = page.message_count;
                self.history_window.total_messages = page.total_messages;
                self.history_window.oldest_index = page.oldest_index;
                self.history_window.newest_index = page.newest_index;
                self.history_window.has_older = page.has_older;
                self.history_window.has_newer = page.has_newer;
                self.history_window.turn_message_indices = page.turn_message_indices;
            }
            HistoryPageQuery::Before { .. } => {
                if self.history_window.newest_index.is_none() {
                    self.history_window.newest_index = page.newest_index;
                }
                if added_entries > 0 {
                    self.scrollback.prepend_child_seed_history(page.scrollback);
                    self.history_window.prefix_entry_count += added_entries;
                    self.history_window.projected_messages += page.message_count;
                }
                self.history_window.total_messages = page.total_messages;
                if let Some(old) = page.oldest_index {
                    self.history_window.oldest_index = Some(old);
                }
                self.history_window.has_older = page.has_older;
                if !page.turn_message_indices.is_empty() {
                    let mut merged = page.turn_message_indices;
                    merged.extend_from_slice(&self.history_window.turn_message_indices);
                    self.history_window.turn_message_indices = merged;
                }
            }
            HistoryPageQuery::After { .. } => {
                if added_entries > 0 {
                    self.scrollback
                        .insert_history_at_offset(page.scrollback, self.history_window.prefix_entry_count);
                    self.history_window.prefix_entry_count += added_entries;
                    self.history_window.projected_messages += page.message_count;
                }
                self.history_window.total_messages = page.total_messages;
                if let Some(new) = page.newest_index {
                    self.history_window.newest_index = Some(new);
                }
                self.history_window.has_newer = page.has_newer;
                self.history_window
                    .turn_message_indices
                    .extend(page.turn_message_indices);
            }
            HistoryPageQuery::Around { target_index, .. } => {
                self.scrollback.replace_history_range(
                    page.scrollback,
                    0,
                    self.history_window.prefix_entry_count,
                );
                self.history_window.prefix_entry_count = added_entries;
                self.history_window.projected_messages = page.message_count;
                self.history_window.total_messages = page.total_messages;
                self.history_window.oldest_index = page.oldest_index;
                self.history_window.newest_index = page.newest_index;
                self.history_window.has_older = page.has_older;
                self.history_window.has_newer = page.has_newer;
                self.history_window.turn_message_indices = page.turn_message_indices;

                // Focus viewport on the jumped target turn inside the new window.
                if let Some(local_turn_idx) = self
                    .history_window
                    .turn_message_indices
                    .iter()
                    .position(|&idx| idx == target_index)
                    .or_else(|| {
                        self.history_window
                            .turn_message_indices
                            .iter()
                            .rposition(|&idx| idx <= target_index)
                    })
                {
                    self.scrollback.jump_to_turn(local_turn_idx);
                }
            }
        }

        self.history_is_partial = self.history_window.has_older || self.history_window.has_newer;
        self.history_page_cursor = if self.history_window.has_older {
            self.history_window.oldest_index.map(|i| i.to_string())
        } else {
            None
        };
        crate::app::subagent::refresh_conversation_target_labels_in_scrollback(
            &mut self.scrollback,
            &self.session.subagent_sessions,
            None,
        );
    }

    /// When a heavily verb-folded session loads a partial `Latest` or `Before` page whose rendered
    /// height still fits inside the viewport, chain another `Before` page (bounded to 600 messages)
    /// so the transcript fills the viewport and upward scrolling works immediately.
    pub(in crate::app) fn autofill_older_history_if_underfilled(
        &mut self,
        query: HistoryPageQuery,
        effects: &mut Vec<Effect>,
    ) {
        if !matches!(
            query,
            HistoryPageQuery::Latest { .. } | HistoryPageQuery::Before { .. }
        ) {
            return;
        }
        if !self.history_window.has_older
            || self.history_page_request.is_some()
            || self.history_window.projected_messages >= 600
        {
            return;
        }
        let (_, viewport_height, total_height) = self.scrollback.scroll_info();
        if viewport_height > 0 && total_height > viewport_height as usize {
            return;
        }
        if let Some(before_index) = self.history_window.oldest_index {
            self.request_history_page(
                HistoryPageQuery::Before {
                    before_index,
                    limit: DEFAULT_HISTORY_PAGE_LIMIT,
                },
                effects,
            );
        }
    }

    /// Hydrate resident scrollback directly from a `grow_runtime` message slice,
    /// preserving the current view's appearance configuration.
    #[cfg(test)]
    pub(in crate::app) fn project_transcript_messages(&mut self, messages: &[TranscriptMessage]) {
        let appearance = self.scrollback.appearance().clone();
        let cwd = Some(self.session.cwd.clone());
        let mut projection = TranscriptProjection::from_messages(messages);
        projection.scrollback.set_appearance(appearance);
        projection.scrollback.set_cwd(cwd);
        let entry_count = projection.scrollback.len();
        self.scrollback = projection.scrollback;
        crate::app::subagent::refresh_conversation_target_labels_in_scrollback(
            &mut self.scrollback,
            &self.session.subagent_sessions,
            None,
        );
        self.history_window.projected_messages = messages.len();
        self.history_window.total_messages = messages.len();
        self.history_window.prefix_entry_count = entry_count;
        self.history_window.oldest_index = messages.first().map(|m| m.index);
        self.history_window.newest_index = messages.last().map(|m| m.index);
        self.history_window.has_older = false;
        self.history_window.has_newer = false;
        self.history_window.turn_message_indices = messages
            .iter()
            .filter(|m| m.role == "user" && !m.synthetic)
            .map(|m| m.index)
            .collect();
        self.history_is_partial = false;
        self.history_page_cursor = None;
    }

    #[cfg(test)]
    pub(in crate::app) fn history_older_cursor(&self) -> Option<&str> {
        self.history_page_cursor.as_deref()
    }

    #[cfg(test)]
    pub(in crate::app) fn history_prefix_len(&self) -> usize {
        self.history_window.prefix_entry_count
    }

    pub(super) fn history_window_bounds(&self) -> (Option<u64>, Option<u64>, bool, bool) {
        (
            self.history_window.oldest_index,
            self.history_window.newest_index,
            self.history_window.has_older,
            self.history_window.has_newer,
        )
    }

    pub(super) fn local_turn_index_for_message(&self, message_index: u64) -> Option<usize> {
        self.history_window
            .turn_message_indices
            .iter()
            .position(|&idx| idx == message_index)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use grow_runtime::events::{HistoryMeta, HistoryPageQuery, TranscriptMessage};

    use crate::app::actions::{Effect, ProjectedHistoryPage};
    use crate::app::agent_view::test_agent_view;
    use crate::event_model;
    use crate::transcript_projection::TranscriptProjection;

    fn make_msg(index: u64, role: &str, text: &str) -> TranscriptMessage {
        TranscriptMessage {
            index,
            role: role.into(),
            text: text.into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: None,
        }
    }

    fn projected_page(
        msgs: &[TranscriptMessage],
        total_messages: usize,
        has_older: bool,
        has_newer: bool,
    ) -> Box<ProjectedHistoryPage> {
        let proj = TranscriptProjection::from_messages(msgs);
        let turn_message_indices = msgs
            .iter()
            .filter(|m| m.role == "user" && !m.synthetic)
            .map(|m| m.index)
            .collect();
        Box::new(ProjectedHistoryPage {
            scrollback: proj.scrollback,
            total_messages,
            oldest_index: msgs.first().map(|m| m.index),
            newest_index: msgs.last().map(|m| m.index),
            has_older,
            has_newer,
            turn_message_indices,
            message_count: msgs.len(),
        })
    }

    #[test]
    fn project_transcript_messages_hydrates_resident_scrollback() {
        let mut view = test_agent_view(Some("s1"), PathBuf::from("/tmp"));
        let messages = vec![
            make_msg(0, "user", "first question"),
            make_msg(1, "assistant", "first answer"),
        ];

        view.project_transcript_messages(&messages);

        assert!(!view.history_is_partial);
        assert_eq!(view.history_older_cursor(), None);
        assert_eq!(view.scrollback.turn_count(), 1);
    }

    #[test]
    fn off_thread_latest_before_and_around_pages_merge_and_preserve_live_tail() {
        let mut view = test_agent_view(Some("s-paged"), PathBuf::from("/tmp"));
        let sid = event_model::SessionId::new("s-paged");
        view.arm_history_load_with_meta(HistoryMeta {
            total_messages: 6,
            total_turns: 3,
            latest_index: Some(5),
        });
        let mut effects = Vec::new();
        assert!(view.request_latest_history_page(&mut effects));
        let (generation, req_id, query) = match &effects[0] {
            Effect::ReadHistoryPage {
                generation,
                request_id,
                query,
                ..
            } => (*generation, *request_id, *query),
            other => panic!("expected ReadHistoryPage, got {other:?}"),
        };

        // Simulate a live tail notice arriving BEFORE Latest page finishes!
        view.scrollback
            .push_block(crate::scrollback::block::RenderBlock::notice("live tail notice"));
        assert_eq!(view.scrollback.len(), 1);

        // Apply Latest page (turn 3: indices 4..=5) with has_older = true.
        let latest_msgs = vec![make_msg(4, "user", "turn 3"), make_msg(5, "assistant", "ans 3")];
        view.apply_history_page_loaded(&sid, generation, req_id, query, Ok(projected_page(&latest_msgs, 6, true, false)));
        assert!(view.history_is_partial);
        assert_eq!(view.history_older_cursor(), Some("4"));
        assert_eq!(view.scrollback.turn_count(), 1);
        assert_eq!(view.scrollback.len(), view.history_prefix_len() + 1, "live tail notice preserved");

        // Request Before page (turn 2: indices 2..=3) -> prepends before turn 3 while preserving tail!
        effects.clear();
        let before_q = HistoryPageQuery::Before {
            before_index: 4,
            limit: 2,
        };
        assert!(view.request_history_page(before_q, &mut effects));
        let req2 = view.history_page_request.unwrap();
        let older_msgs = vec![make_msg(2, "user", "turn 2"), make_msg(3, "assistant", "ans 2")];
        view.apply_history_page_loaded(&sid, generation, req2, before_q, Ok(projected_page(&older_msgs, 6, true, true)));
        assert_eq!(view.scrollback.turn_count(), 2);
        assert_eq!(view.history_older_cursor(), Some("2"));
        assert_eq!(view.local_turn_index_for_message(2), Some(0));
        assert_eq!(view.local_turn_index_for_message(4), Some(1));

        // Stale generation response is ignored!
        let stale_msgs = vec![make_msg(0, "user", "stale")];
        view.apply_history_page_loaded(
            &sid,
            generation + 99,
            req2,
            before_q,
            Ok(projected_page(&stale_msgs, 6, false, false)),
        );
        assert_eq!(view.scrollback.turn_count(), 2);
    }

    #[test]
    fn historical_replay_hydration_resolves_cross_conversation_target_titles() {
        use grow_runtime::events::TranscriptToolCall;
        use serde_json::json;

        let mut view = test_agent_view(Some("s-replay"), PathBuf::from("/tmp"));
        let sid = event_model::SessionId::new("s-replay");
        view.session.subagent_sessions.insert(
            "conv_arch_1".into(),
            crate::app::subagent::SubagentInfo::from_runtime_entry(&grow_runtime::SubagentEntry {
                conversation_id: "conv_arch_1".into(),
                parent_id: Some("main".into()),
                profile_id: "software-engineering/software-architect".into(),
                lifecycle: "completed".into(),
                phase: None,
                worktree_path: None,
                active_headline: None,
                description: Some("核对 OpenSpec 规格和实现状态".into()),
                initial_prompt: None,
                model: Some("deepseek/deepseek-flash".into()),
                effort: None,
                task_board_rev: None,
                todos: Vec::new(),
            }),
        );

        let replay_msgs = vec![
            make_msg(0, "user", "review openspec"),
            TranscriptMessage {
                index: 1,
                role: "assistant".into(),
                text: String::new(),
                reasoning: None,
                images_count: 0,
                tool_calls: vec![
                    TranscriptToolCall {
                        call_id: "call_send".into(),
                        name: "conversation_send".into(),
                        arguments: json!({
                            "targetId": "conv_arch_1",
                            "content": "请主查 U03"
                        }),
                        result_text: Some(json!({"status": "sent"}).to_string()),
                        is_error: false,
                    },
                    TranscriptToolCall {
                        call_id: "call_land".into(),
                        name: "worktree_land".into(),
                        arguments: json!({
                            "action": "apply",
                            "conversation_id": "conv_arch_1"
                        }),
                        result_text: Some(json!({"ok": true}).to_string()),
                        is_error: false,
                    },
                ],
                synthetic: false,
                created_at: None,
            },
        ];

        let extract_titles = |sb: &crate::scrollback::state::ScrollbackState| -> Vec<String> {
            sb.iter_entries()
                .filter_map(|(_, e)| match &e.block {
                    crate::scrollback::block::RenderBlock::ToolCall(
                        crate::scrollback::blocks::ToolCallBlock::Other(b),
                    ) if b.target_conversation_id.as_deref() == Some("conv_arch_1") => {
                        Some(b.name.clone())
                    }
                    _ => None,
                })
                .collect()
        };

        // 1. Direct resident transcript hydration resolves titles immediately.
        view.project_transcript_messages(&replay_msgs);
        assert_eq!(
            extract_titles(&view.scrollback),
            vec![
                "Send to conversation → 核对 OpenSpec 规格和实现状态".to_owned(),
                "Worktree apply → 核对 OpenSpec 规格和实现状态".to_owned(),
            ]
        );

        // 2. Off-thread paged history load also resolves titles on merge.
        view.scrollback = crate::scrollback::state::ScrollbackState::new();
        view.arm_history_load_with_meta(HistoryMeta {
            total_messages: 2,
            total_turns: 1,
            latest_index: Some(1),
        });
        let mut effects = Vec::new();
        assert!(view.request_latest_history_page(&mut effects));
        let (generation, req_id, query) = match &effects[0] {
            Effect::ReadHistoryPage {
                generation,
                request_id,
                query,
                ..
            } => (*generation, *request_id, *query),
            other => panic!("expected ReadHistoryPage, got {other:?}"),
        };
        view.apply_history_page_loaded(
            &sid,
            generation,
            req_id,
            query,
            Ok(projected_page(&replay_msgs, 2, false, false)),
        );
        assert_eq!(
            extract_titles(&view.scrollback),
            vec![
                "Send to conversation → 核对 OpenSpec 规格和实现状态".to_owned(),
                "Worktree apply → 核对 OpenSpec 规格和实现状态".to_owned(),
            ]
        );
    }
}
