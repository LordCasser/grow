use super::*;

use std::path::PathBuf;
use std::time::Duration;

use grow_runtime::storage::SessionTraceFile;

use crate::scrollback::blocks::{ExecuteToolCallBlock, ToolCallBlock};
use crate::scrollback::entry::EntryId;

fn event(update: ProjectedUpdate) -> TranscriptEvent {
    TranscriptEvent {
        update,
        timestamp_ms: None,
    }
}

fn acp_event(update: event_model::SessionUpdate, prompt_id: Option<&str>) -> TranscriptEvent {
    let mut meta = event_model::Meta::new();
    if let Some(prompt_id) = prompt_id {
        meta.insert(
            "promptId".into(),
            serde_json::Value::String(prompt_id.into()),
        );
    }
    event(ProjectedUpdate::SessionUpdate(Box::new(
        event_model::SessionNotification::new(event_model::SessionId::new("projection-test"), update)
            .meta((!meta.is_empty()).then_some(meta)),
    )))
}

fn tool_call(id: &str) -> event_model::SessionUpdate {
    event_model::SessionUpdate::ToolCall(
        event_model::ToolCall::new(
            event_model::ToolCallId::new(std::sync::Arc::<str>::from(id)),
            "sleep 60",
        )
        .kind(event_model::ToolKind::Execute)
        .status(event_model::ToolCallStatus::Pending)
        .raw_input(Some(serde_json::json!({
            "command": "sleep 60",
            "description": "wait for a process",
        }))),
    )
}

fn tool_terminal(id: &str, status: event_model::ToolCallStatus) -> event_model::SessionUpdate {
    event_model::SessionUpdate::ToolCallUpdate(event_model::ToolCallUpdate::new(
        event_model::ToolCallId::new(std::sync::Arc::<str>::from(id)),
        event_model::ToolCallUpdateFields::new().status(Some(status)),
    ))
}

fn user_message(text: &str, hide_from_scrollback: bool) -> event_model::SessionUpdate {
    let mut chunk_meta = event_model::Meta::new();
    if hide_from_scrollback {
        chunk_meta.insert(
            crate::stream::meta::user_message_chunk_meta::HIDE_FROM_SCROLLBACK.into(),
            serde_json::Value::Bool(true),
        );
    }
    event_model::SessionUpdate::UserMessageChunk(
        event_model::ContentChunk::new(event_model::ContentBlock::Text(event_model::TextContent::new(text)))
            .meta((!chunk_meta.is_empty()).then_some(chunk_meta)),
    )
}

fn assistant_message(text: &str) -> event_model::SessionUpdate {
    event_model::SessionUpdate::AgentMessageChunk(event_model::ContentChunk::new(event_model::ContentBlock::Text(
        event_model::TextContent::new(text),
    )))
}

fn turn_completed(prompt_id: &str, stop_reason: &str) -> TranscriptEvent {
    event(ProjectedUpdate::TurnCompleted {
        prompt_id: prompt_id.into(),
        stop_reason: stop_reason.into(),
        agent_result: None,
    })
}

fn execute_entries(
    projection: &TranscriptProjection,
) -> Vec<(
    EntryId,
    &crate::scrollback::entry::ScrollbackEntry,
    &ExecuteToolCallBlock,
)> {
    projection
        .scrollback
        .iter_entries()
        .filter_map(|(id, entry)| match &entry.block {
            RenderBlock::ToolCall(ToolCallBlock::Execute(block)) => Some((id, entry, block)),
            _ => None,
        })
        .collect()
}

fn assistant_entries(projection: &TranscriptProjection) -> Vec<(EntryId, String)> {
    projection
        .scrollback
        .iter_entries()
        .filter_map(|(id, entry)| match &entry.block {
            RenderBlock::AgentMessage(block) => Some((id, block.text())),
            _ => None,
        })
        .collect()
}

fn markdown(projection: &TranscriptProjection) -> String {
    crate::scrollback::export::render_entries_to_full_markdown(
        projection.scrollback.iter_entries().map(|(_, entry)| entry),
        &[],
    )
}

#[test]
fn from_messages_and_assistant_message_text_select_latest_turns() {
    let empty = TranscriptProjection::from_messages(&[]);
    assert_eq!(
        assistant_message_text(&empty.scrollback, 1),
        Err("No assistant messages to copy".into())
    );

    let messages = vec![
        TranscriptMessage {
            index: 0,
            role: "user".into(),
            text: "first question".into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: Some("2026-10-01T00:00:00Z".into()),
        },
        TranscriptMessage {
            index: 1,
            role: "assistant".into(),
            text: "first answer".into(),
            reasoning: Some("thinking step".into()),
            images_count: 0,
            tool_calls: vec![TranscriptToolCall {
                call_id: "c1".into(),
                name: "bash".into(),
                arguments: serde_json::json!({"command": "echo ok"}),
                result_text: Some("ok\n".into()),
                is_error: false,
            }],
            synthetic: false,
            created_at: Some("2026-10-01T00:00:01Z".into()),
        },
        TranscriptMessage {
            index: 2,
            role: "user".into(),
            text: "second question".into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: Some("2026-10-01T00:00:02Z".into()),
        },
        TranscriptMessage {
            index: 3,
            role: "assistant".into(),
            text: "second answer".into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: Some("2026-10-01T00:00:03Z".into()),
        },
    ];
    let projected = TranscriptProjection::from_messages(&messages);
    assert_eq!(
        assistant_message_text(&projected.scrollback, 1),
        Ok("second answer".into())
    );
    assert_eq!(
        assistant_message_text(&projected.scrollback, 2),
        Ok("first answer".into())
    );
    assert_eq!(
        assistant_message_text(&projected.scrollback, 3),
        Err("Only 2 assistant messages available to copy".into())
    );
    assert_eq!(projected.unresolved_tools(), 0);
}

#[test]
fn cancelled_tool_stays_pending_across_next_prompt_and_assistant_response() {
    let mut projection = TranscriptProjection::default();
    projection.apply(acp_event(tool_call("tool-p1"), Some("p1")));
    let (tool_id, _, _) = execute_entries(&projection)
        .into_iter()
        .next()
        .expect("pending Execute should create one row");

    projection.apply(turn_completed("p1", "cancelled"));
    projection.apply(acp_event(user_message("next prompt", false), Some("p2")));
    projection.apply(acp_event(assistant_message("response p2"), Some("p2")));

    let tools = execute_entries(&projection);
    assert_eq!(tools.len(), 1, "the pending tool row must remain unique");
    assert_eq!(tools[0].0, tool_id);
    assert!(tools[0].1.is_running, "the snapshot has no tool terminal");
    assert_eq!(
        tools[0].2.started_at, None,
        "replay must not invent a local start time"
    );
    assert_eq!(
        tools[0].2.elapsed_ms, None,
        "replay must not invent elapsed time"
    );

    let rendered = markdown(&projection);
    assert!(rendered.contains("still running at the captured snapshot"));
    assert!(rendered.contains("Turn cancelled"));
    assert!(!rendered.contains("Turn p1"));
    assert_eq!(assistant_entries(&projection).len(), 1);
    assert_eq!(assistant_entries(&projection)[0].1, "response p2");
}

#[test]
fn subagent_elapsed_uses_source_time_and_finish_freezes_duration() {
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent {
        update: ProjectedUpdate::SubagentSpawned {
            subagent_id: "s".into(),
            child_session_id: "s".into(),
            subagent_type: "explore".into(),
            description: "inspect".into(),
            model: None,
        },
        timestamp_ms: Some(1_000),
    });
    let frame = projection.surfaces.frame(Some(61_000), false);
    assert_eq!(
        projection.surfaces.subagents["s"].display_elapsed_at(frame.now()),
        Duration::from_secs(60)
    );
    assert_eq!(
        projection.surfaces.frame(Some(61_000), false),
        frame,
        "paused source clock freezes every task surface"
    );
    projection.apply(TranscriptEvent {
        update: ProjectedUpdate::SubagentFinished {
            child_session_id: "s".into(),
            status: "completed".into(),
            duration_ms: 70_000,
            error: None,
        },
        timestamp_ms: Some(71_000),
    });
    assert!(projection.surfaces.subagents["s"].finished);
    assert_eq!(
        projection.surfaces.subagents["s"]
            .display_elapsed_at(projection.surfaces.frame(Some(1_000_000), true).now()),
        Duration::from_secs(70)
    );
}

#[test]
fn interrupted_turn_followup_owns_the_status_row_and_delayed_terminal_does_not_hide_it() {
    let mut projection = TranscriptProjection::default();
    let mut first = acp_event(user_message("first", false), Some("p1"));
    first.timestamp_ms = Some(1_000);
    projection.apply(first);
    projection.apply(turn_completed("p1", "cancelled"));
    assert!(!projection.surfaces.turn_active);
    let mut second = acp_event(user_message("followup", false), Some("p2"));
    second.timestamp_ms = Some(10_000);
    projection.apply(second);
    projection.apply(turn_completed("p1", "cancelled"));
    assert!(projection.surfaces.turn_active);
    assert_eq!(projection.surfaces.turn_started_ms, Some(10_000));
    projection.apply(turn_completed("p2", "end_turn"));
    assert!(!projection.surfaces.turn_active);
}

#[test]
fn goal_and_behavior_updates_cannot_resurrect_cleared_goals() {
    let mut p = TranscriptProjection::default();
    let goal = |status: &str| {
        event(ProjectedUpdate::GoalUpdated {
            goal_id: "g".into(),
            objective: "inspect".into(),
            status: status.into(),
            tokens_used: 10,
            token_budget: None,
            status_message: None,
        })
    };
    p.apply(acp_event(
        event_model::SessionUpdate::CurrentModeUpdate(event_model::CurrentModeUpdate::new(
            event_model::SessionModeId::new("goal"),
        )),
        None,
    ));
    assert_eq!(p.behavior_label().as_deref(), Some("goal"));
    p.apply(goal("active"));
    assert_eq!(p.goal_status(), Some("active"));
    p.apply(goal("paused"));
    assert_eq!(p.goal_status(), Some("paused"));
    p.apply(goal("cleared"));
    p.apply(goal("active"));
    assert_eq!(p.goal_status(), None);
}

#[test]
fn cross_turn_tool_terminal_updates_the_original_execute_row_once() {
    for status in [event_model::ToolCallStatus::Failed, event_model::ToolCallStatus::Completed] {
        let mut projection = TranscriptProjection::default();
        projection.apply(acp_event(tool_call("tool-p1"), Some("p1")));
        let original_id = execute_entries(&projection)[0].0;
        projection.apply(turn_completed("p1", "cancelled"));
        projection.apply(acp_event(user_message("next prompt", false), Some("p2")));
        projection.apply(acp_event(assistant_message("response p2"), Some("p2")));

        projection.apply(acp_event(tool_terminal("tool-p1", status), Some("p2")));

        let tools = execute_entries(&projection);
        assert_eq!(
            tools.len(),
            1,
            "terminal status {status:?} must not duplicate the tool"
        );
        assert_eq!(
            tools[0].0, original_id,
            "terminal status {status:?} must replace in place"
        );
        assert!(!tools[0].1.is_running);
        assert_eq!(tools[0].2.started_at, None);
        assert_eq!(tools[0].2.elapsed_ms, None);
        match status {
            event_model::ToolCallStatus::Failed => {
                assert_eq!(tools[0].2.error.as_deref(), Some("Command failed"));
            }
            event_model::ToolCallStatus::Completed => assert_eq!(tools[0].2.error, None),
            _ => unreachable!(),
        }
        assert_eq!(assistant_entries(&projection).len(), 1);
    }
}

#[test]
fn late_old_terminal_does_not_split_new_assistant_message_and_deduplicates() {
    let mut projection = TranscriptProjection::default();
    projection.apply(acp_event(assistant_message("answer p1"), Some("p1")));
    projection.apply(acp_event(user_message("prompt p2", false), Some("p2")));
    projection.apply(acp_event(assistant_message("A"), Some("p2")));
    let p2_entry_id = assistant_entries(&projection)[1].0;

    projection.apply(turn_completed("p1", "cancelled"));
    let notices_after_first_terminal = projection
        .scrollback
        .iter_entries()
        .filter(|(_, entry)| matches!(&entry.block, RenderBlock::Notice(_)))
        .count();
    projection.apply(turn_completed("p1", "cancelled"));
    let notices_after_duplicate = projection
        .scrollback
        .iter_entries()
        .filter(|(_, entry)| matches!(&entry.block, RenderBlock::Notice(_)))
        .count();
    projection.apply(acp_event(assistant_message("B"), Some("p2")));

    let assistant = assistant_entries(&projection);
    assert_eq!(
        assistant.len(),
        2,
        "p2 chunks must stay in one assistant row"
    );
    assert_eq!(assistant[0].1, "answer p1");
    assert_eq!(assistant[1], (p2_entry_id, "AB".to_owned()));
    assert_eq!(notices_after_first_terminal, 1);
    assert_eq!(notices_after_duplicate, notices_after_first_terminal);
    assert!(
        projection
            .scrollback
            .get_by_id(p2_entry_id)
            .unwrap()
            .is_running,
        "the late p1 terminal must leave the p2 response open",
    );
}

#[test]
fn duplicate_user_echo_does_not_split_the_existing_reply() {
    for hidden in [false, true] {
        let mut projection = TranscriptProjection::default();
        let echo = || {
            let mut chunk_meta = event_model::Meta::new();
            chunk_meta.insert("messageId".into(), serde_json::json!("p1"));
            chunk_meta.insert(
                crate::stream::meta::user_message_chunk_meta::HIDE_FROM_SCROLLBACK.into(),
                serde_json::json!(hidden),
            );
            acp_event(
                event_model::SessionUpdate::UserMessageChunk(
                    event_model::ContentChunk::new(event_model::ContentBlock::Text(event_model::TextContent::new(
                        "prompt",
                    )))
                    .meta(Some(chunk_meta)),
                ),
                Some("p1"),
            )
        };
        projection.apply(echo());
        projection.apply(acp_event(assistant_message("A"), Some("p1")));
        let reply_id = assistant_entries(&projection)[0].0;
        projection.apply(echo());
        projection.apply(acp_event(assistant_message("B"), Some("p1")));
        assert_eq!(
            assistant_entries(&projection),
            vec![(reply_id, "AB".into())]
        );
        assert_eq!(
            projection
                .scrollback
                .iter_entries()
                .filter(|(_, entry)| matches!(entry.block, RenderBlock::UserPrompt(_)))
                .count(),
            usize::from(!hidden)
        );
    }
}

#[test]
fn hidden_user_echo_separates_prompt_turns_without_leaking_its_body() {
    let mut projection = TranscriptProjection::default();
    projection.apply(acp_event(assistant_message("answer p1"), Some("p1")));
    projection.apply(acp_event(
        user_message("private synthetic echo", true),
        Some("p2"),
    ));
    projection.apply(acp_event(assistant_message("answer p2"), Some("p2")));

    let assistant = assistant_entries(&projection);
    assert_eq!(
        assistant.len(),
        2,
        "the hidden prompt still closes the previous turn"
    );
    assert_ne!(assistant[0].0, assistant[1].0);
    assert_eq!(assistant[0].1, "answer p1");
    assert_eq!(assistant[1].1, "answer p2");
    assert_eq!(
        projection
            .scrollback
            .iter_entries()
            .filter(|(_, entry)| matches!(&entry.block, RenderBlock::UserPrompt(_)))
            .count(),
        0,
        "a hidden echo must not create a user row",
    );
    let rendered = markdown(&projection);
    assert!(!rendered.contains("private synthetic echo"));
    assert!(rendered.contains("answer p1"));
    assert!(rendered.contains("answer p2"));
}

#[test]
fn from_trace_reconstructs_parent_and_subagent_conversations_and_artifacts() {
    let mut meta = GrowSessionMeta::new("root-sess", Path::new("/repo"));
    meta.title = Some("Root Title".into());
    let journal = [
        serde_json::json!({
            "changes": [{
                "id": "session:meta",
                "value": {
                    "createdAt": "2026-12-02T00:00:00Z",
                    "updatedAt": "2026-12-02T00:00:00Z",
                    "metadata": meta.to_metadata_value()
                }
            }]
        }),
        serde_json::json!({
            "conversationId": "main",
            "message": {
                "role": "user",
                "parts": [{"type": "text", "text": "p1.abc123"}]
            }
        }),
        serde_json::json!({
            "conversationId": "main",
            "message": {
                "role": "assistant",
                "content": "root reply"
            }
        }),
        serde_json::json!({
            "type": "conversation_created",
            "conversationId": "sub-1",
            "parentId": "main",
            "profileId": "explore",
            "description": "scan repo",
            "timestampMs": 2000
        }),
        serde_json::json!({
            "conversationId": "sub-1",
            "message": {
                "role": "assistant",
                "content": "child finding"
            }
        }),
    ]
    .iter()
    .map(|v| format!("{v}\n"))
    .collect::<String>();

    let trace = SessionTraceSnapshot {
        session_id: "root-sess".into(),
        files: vec![
            SessionTraceFile {
                relative_path: PathBuf::from("artifacts/abc123.txt"),
                bytes: b"hydrated prompt body".to_vec(),
            },
            SessionTraceFile {
                relative_path: PathBuf::from("journal.jsonl"),
                bytes: journal.into_bytes(),
            },
        ],
    };

    let mut snap = TranscriptSnapshot::from_trace(&trace).unwrap();
    assert_eq!(snap.nodes.len(), 2);
    assert_eq!(snap.nodes[0].session_id, "root-sess");
    assert_eq!(snap.nodes[0].children, vec!["sub-1"]);
    assert_eq!(snap.nodes[1].session_id, "sub-1");
    assert_eq!(snap.nodes[1].parent_id.as_deref(), Some("root-sess"));

    let root_session = snap.read_session("root-sess").unwrap();
    assert_eq!(root_session.messages[0].text, "hydrated prompt body");
    let child_session = snap.read_session("sub-1").unwrap();
    assert_eq!(child_session.messages[0].text, "child finding");

    let projected = TranscriptProjection::from_trace(&trace);
    let rendered = markdown(&projected);
    assert!(rendered.contains("hydrated prompt body"));
    assert!(rendered.contains("root reply"));
    assert!(projected.has_subagent("sub-1"));
}

#[test]
fn turn_completed_maps_error_and_rate_limit_tones_without_leaking_prompt_id() {
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent {
        update: ProjectedUpdate::TurnCompleted {
            prompt_id: "p_01internal_err".into(),
            stop_reason: "error".into(),
            agent_result: Some("upstream 502".into()),
        },
        timestamp_ms: Some(1_000),
    });
    projection.apply(TranscriptEvent {
        update: ProjectedUpdate::TurnCompleted {
            prompt_id: "p_01internal_rl".into(),
            stop_reason: "rate_limit".into(),
            agent_result: Some("retry after 30s".into()),
        },
        timestamp_ms: Some(2_000),
    });

    let notices: Vec<_> = projection
        .scrollback
        .iter_entries()
        .filter_map(|(_, e)| match &e.block {
            crate::scrollback::block::RenderBlock::Notice(n) => Some((n.tone, n.text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        notices,
        vec![
            (NoticeTone::Error, "Turn failed: upstream 502"),
            (NoticeTone::Warning, "Turn rate-limited: retry after 30s"),
        ]
    );
}

#[test]
fn from_trace_unpacks_solaris_v1_changes_journal_and_projects_delegated_child_prompt() {
    let mut meta = GrowSessionMeta::new("root-v3", Path::new("/repo"));
    meta.title = Some("Root Session".into());
    meta.agent_name = Some("grow".into());
    let journal = [
        serde_json::json!({
            "version": 1,
            "seq": 1,
            "changes": [{
                "id": "session:meta",
                "value": {
                    "createdAt": "2026-12-02T13:38:00Z",
                    "updatedAt": "2026-12-02T13:38:00Z",
                    "metadata": meta.to_metadata_value()
                }
            }]
        }),
        serde_json::json!({
            "version": 1,
            "seq": 2,
            "changes": [{
                "id": "conversation:main",
                "value": {
                    "conversationId": "main",
                    "parentId": null,
                    "profileKey": "grow",
                    "lifecycle": "idle"
                }
            }]
        }),
        serde_json::json!({
            "version": 1,
            "seq": 3,
            "changes": [
                {
                    "id": "conv:conv_abc:msg:0",
                    "value": {
                        "index": 0,
                        "role": "user",
                        "content": "只读检查仓库代码并追踪同步入口",
                        "createdAt": "2026-12-02T13:39:00Z"
                    }
                },
                {
                    "id": "conversation:conv_abc",
                    "value": {
                        "conversationId": "conv_abc",
                        "parentId": "main",
                        "profileKey": "explore",
                        "lifecycle": "active",
                        "activeBinding": { "model": "deepseek/deepseek-flash" },
                        "createdAt": "2026-12-02T13:39:00Z"
                    }
                }
            ]
        }),
        serde_json::json!({
            "version": 1,
            "seq": 4,
            "changes": [{
                "id": "conv:conv_abc:msg:1",
                "value": {
                    "index": 1,
                    "role": "assistant",
                    "content": "我会先查看仓库结构。",
                    "createdAt": "2026-12-02T13:39:05Z"
                }
            }]
        }),
    ]
    .iter()
    .map(serde_json::Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");

    let trace = grow_runtime::storage::SessionTraceSnapshot {
        session_id: "root-v3".into(),
        files: vec![grow_runtime::storage::SessionTraceFile {
            relative_path: std::path::PathBuf::from("journal.jsonl"),
            bytes: journal.into_bytes(),
        }],
    };
    let mut snap = TranscriptSnapshot::from_trace(&trace).expect("parse v3 journal");
    let child_node = snap
        .nodes
        .iter()
        .find(|n| n.session_id == "conv_abc")
        .expect("child node discovered");
    assert_eq!(
        child_node.title.as_deref(),
        Some("只读检查仓库代码并追踪同步入口")
    );

    let child_session = snap.read_session("conv_abc").expect("child session");
    let mut proj = TranscriptProjection::default();
    for ev in child_session.events {
        proj.apply(ev);
    }
    proj.finish_snapshot();
    match &proj.scrollback.entry(0).unwrap().block {
        crate::scrollback::block::RenderBlock::UserPrompt(u) => {
            assert_eq!(u.delegated_from.as_deref(), Some("main"));
            assert_eq!(u.delegated_agent.as_deref(), Some("explore"));
            assert_eq!(u.message_id.as_deref(), Some("delegated-prompt:conv_abc"));
            assert_eq!(u.text, "只读检查仓库代码并追踪同步入口");
        }
        other => panic!("expected delegated UserPrompt at index 0, got {other:?}"),
    }
}

#[test]
fn capture_in_fails_closed_on_corrupted_or_unsupported_solaris_v1_journals() {
    use grow_runtime::storage::session_volume_dir_in;

    let home = tempfile::tempdir().unwrap();
    let mut meta = GrowSessionMeta::new("corrupt-solaris-v1", Path::new("/repo"));
    meta.title = Some("Valid Meta Line 1".into());

    // 1. Valid Solaris v1 line 1 (`session:meta`) + corrupted line 2 MUST fail closed.
    let corrupt_dir = session_volume_dir_in(home.path(), "corrupt-solaris-v1").unwrap();
    std::fs::create_dir_all(&corrupt_dir).unwrap();
    let line1 = serde_json::json!({
        "version": 1,
        "seq": 1,
        "changes": [{
            "id": "session:meta",
            "value": {
                "createdAt": "2026-12-02T13:38:00Z",
                "updatedAt": "2026-12-02T13:38:00Z",
                "metadata": meta.to_metadata_value()
            }
        }]
    });
    std::fs::write(
        corrupt_dir.join("journal.jsonl"),
        format!("{line1}\n{{\"version\":1,\"seq\":2,\"changes\":\"not-an-array\"\n"),
    )
    .unwrap();
    let corrupt_err = TranscriptSnapshot::capture_in(home.path(), "corrupt-solaris-v1")
        .expect_err("corrupted Solaris v1 journal must fail closed instead of falling back");
    assert!(
        corrupt_err.to_string().contains("failed to inspect session"),
        "unexpected error: {corrupt_err:#}"
    );

    // 2. Solaris v1 journal declaring unsupported future schemaVersion MUST fail closed.
    let unsupported_dir = session_volume_dir_in(home.path(), "future-schema-v99").unwrap();
    std::fs::create_dir_all(&unsupported_dir).unwrap();
    let mut future_meta = GrowSessionMeta::new("future-schema-v99", Path::new("/repo"));
    future_meta.title = Some("Future Schema".into());
    let future_line1 = serde_json::json!({
        "version": 1,
        "seq": 1,
        "changes": [{
            "id": "session:meta",
            "value": {
                "schemaVersion": 99,
                "createdAt": "2026-12-02T13:38:00Z",
                "updatedAt": "2026-12-02T13:38:00Z",
                "metadata": future_meta.to_metadata_value()
            }
        }]
    });
    std::fs::write(
        unsupported_dir.join("journal.jsonl"),
        format!("{future_line1}\n"),
    )
    .unwrap();
    let future_err = TranscriptSnapshot::capture_in(home.path(), "future-schema-v99")
        .expect_err("unsupported schemaVersion journal must fail closed");
    assert!(
        future_err.to_string().contains("failed to inspect session"),
        "unexpected error: {future_err:#}"
    );
}

#[test]
fn replayed_cancelled_partial_assistant_emits_cancelled_notice_and_is_excluded_from_copy() {
    let messages = vec![
        TranscriptMessage {
            index: 0,
            role: "user".into(),
            text: "complete first turn".into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: Some("2026-12-17T00:00:00Z".into()),
        },
        TranscriptMessage {
            index: 1,
            role: "assistant".into(),
            text: "committed completed answer".into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: Some("2026-12-17T00:00:01Z".into()),
        },
        TranscriptMessage {
            index: 2,
            role: "user".into(),
            text: "interrupted second turn".into(),
            reasoning: None,
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: false,
            created_at: Some("2026-12-17T00:00:02Z".into()),
        },
        TranscriptMessage {
            index: 2,
            role: "assistant".into(),
            text: "half-streamed partial draft\n\n… [partial output truncated]".into(),
            reasoning: Some("interrupted reasoning".into()),
            images_count: 0,
            tool_calls: Vec::new(),
            synthetic: true,
            created_at: Some("2026-12-17T00:00:03Z".into()),
        },
    ];

    let projected = TranscriptProjection::from_messages(&messages);
    let rendered = markdown(&projected);
    assert!(rendered.contains("half-streamed partial draft"));
    assert!(
        rendered.contains("Turn cancelled"),
        "replayed synthetic partial assistant message must project 'Turn cancelled' notice: {rendered}"
    );

    // `/copy` (`assistant_message_text`) must select only committed assistant replies,
    // never cancelled partial output fragments.
    assert_eq!(
        assistant_message_text(&projected.scrollback, 1),
        Ok("committed completed answer".into())
    );
    assert_eq!(
        assistant_message_text(&projected.scrollback, 2),
        Err("Only 1 assistant message available to copy".into())
    );
}
