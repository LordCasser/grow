//! Tests for session forking.

use super::*;

// ── Worktree session tests ───────────────────────────────────────

#[test]
fn open_new_worktree_dialog_sets_dialog_state() {
    let mut app = test_app();
    assert!(app.new_worktree_dialog.is_none());
    let effects = dispatch(Action::OpenNewWorktreeDialog, &mut app);
    assert!(effects.is_empty());
    assert!(app.new_worktree_dialog.is_some());
}

#[test]
fn worktree_forked_sets_session_id_eagerly_and_emits_load() {
    let mut app = test_app_git();
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: Some("orig-sess".into()),
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);

    // Before WorktreeForked: session_id is None, loading_replay is false.
    assert!(app.agents[&id].session.session_id.is_none());
    assert!(!app.agents[&id].session.loading_replay);

    let worktree_path = PathBuf::from("/tmp/grow-worktrees/pager-fork");
    let session_cwd = PathBuf::from("/tmp/grow-worktrees/pager-fork/sub");
    let effects = dispatch(
        Action::TaskComplete(TaskResult::WorktreeForked {
            agent_id: id,
            session_id: event_model::SessionId::new("forked-sess-1"),
            worktree_path,
            session_cwd: session_cwd.clone(),
            code_restored: false,
            restore_summary: None,
        }),
        &mut app,
    );

    // session_id set eagerly.
    assert_eq!(
        app.agents[&id].session.session_id,
        Some(event_model::SessionId::new("forked-sess-1"))
    );
    // loading_replay enabled so UI suppresses redraws during replay.
    assert!(app.agents[&id].session.loading_replay);
    // CWD updated to worktree.
    assert_eq!(app.agents[&id].session.cwd, session_cwd);
    assert!(app.agents[&id].session.is_worktree);
    // Emits LoadSession effect.
    assert_eq!(effects.len(), 1);
    assert!(matches!(&effects[0], Effect::LoadSession { session_id, .. }
                if session_id == "forked-sess-1"));
    // Scrollback has the "Worktree ready" message.
    assert!(!app.agents[&id].scrollback.is_empty());
}

#[test]
fn worktree_forked_with_restore_shows_summary_in_scrollback() {
    let mut app = test_app_git();
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: Some("orig-sess".into()),
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);

    let worktree_path = PathBuf::from("/tmp/grow-worktrees/pager-fork");
    let session_cwd = PathBuf::from("/tmp/grow-worktrees/pager-fork/sub");
    let effects = dispatch(
        Action::TaskComplete(TaskResult::WorktreeForked {
            agent_id: id,
            session_id: event_model::SessionId::new("forked-sess-2"),
            worktree_path,
            session_cwd: session_cwd.clone(),
            code_restored: true,
            restore_summary: Some(
                "checked out abc12345, staged: true, unstaged: false, untracked: 3".into(),
            ),
        }),
        &mut app,
    );

    // Should emit LoadSession.
    assert_eq!(effects.len(), 1);
    assert!(matches!(
        &effects[0],
        Effect::LoadSession { session_id, .. } if session_id == "forked-sess-2"
    ));
    // Scrollback should contain the restore summary.
    let has_restore_msg = app.agents[&id]
        .scrollback
        .entries_in_range(0..app.agents[&id].scrollback.len())
        .iter()
        .any(|e| matches!(&e.block, RenderBlock::Notice(s) if s.text.contains("Code restored")));
    assert!(has_restore_msg, "expected restore summary in scrollback");
}

/// When the server emits `code_restored: false` with a non-empty
/// summary (e.g. "restore aborted (checkout failed)…"), the pager
/// MUST surface a warning banner; a success-only gate would silently
/// drop it.
#[test]
fn worktree_forked_with_restore_failure_shows_warning_banner() {
    let mut app = test_app_git();
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: Some("orig-fail".into()),
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);

    let worktree_path = PathBuf::from("/tmp/grow-worktrees/pager-fail");
    let session_cwd = PathBuf::from("/tmp/grow-worktrees/pager-fail/sub");
    dispatch(
        Action::TaskComplete(TaskResult::WorktreeForked {
            agent_id: id,
            session_id: event_model::SessionId::new("forked-sess-fail"),
            worktree_path,
            session_cwd,
            code_restored: false,
            restore_summary: Some(
                "restore aborted (checkout failed); stash skipped: MERGE_HEAD present".into(),
            ),
        }),
        &mut app,
    );

    let entries = app.agents[&id]
        .scrollback
        .entries_in_range(0..app.agents[&id].scrollback.len());
    let warn = entries.iter().find_map(|e| match &e.block {
        RenderBlock::Notice(s) if s.text.contains("Code restore failed") => Some(&s.text),
        _ => None,
    });
    let text = warn.expect("warning banner missing").as_str();
    assert!(
        text.starts_with('\u{26A0}'),
        "expected ⚠ prefix, got: {text}"
    );
    assert!(text.contains("restore aborted"));
    assert!(text.contains("MERGE_HEAD present"));
    // The success banner must NOT also appear.
    let success_present = entries
        .iter()
        .any(|e| matches!(&e.block, RenderBlock::Notice(s) if s.text.contains("Code restored")));
    assert!(
        !success_present,
        "success banner must not appear on failure"
    );
}

/// A load INITIATION taking over a windowed agent supersedes the window
/// (finalized as failed) so the new load owns the batch/replay state and
/// its own `SessionLoaded` is NOT deferred.
#[test]
fn fork_initiation_supersedes_open_reload_window() {
    let mut app = test_app();
    dispatch(Action::LoadSession("sess-old".into(), None), &mut app);
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        // Settle the fresh-view load, then open a reconnect window.
        agent.scrollback.end_batch();
        agent.session.loading_replay = false;
        agent
            .scrollback
            .push_block(RenderBlock::notice("pre-outage content"));
        agent.begin_session_reload(1);
    }

    let effects = dispatch(
        Action::TaskComplete(TaskResult::ForkSessionReady {
            agent_id: id,
            new_session_id: event_model::SessionId::new("sess-fork"),
            cwd: std::path::PathBuf::from("/tmp"),
        }),
        &mut app,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::LoadSession { .. })),
        "the fork's load proceeds"
    );
    {
        let agent = app.agents.get(&id).unwrap();
        assert!(
            agent.session_reload.is_none(),
            "the initiation finalized the window"
        );
        assert_eq!(
            agent.session.session_id.as_ref().map(|s| s.0.as_ref()),
            Some("sess-fork")
        );
    }

    // The fork's own SessionLoaded is not deferred — it settles the batch.
    dispatch(
        Action::TaskComplete(TaskResult::SessionLoaded {
            agent_id: id,
            session_id: event_model::SessionId::new("sess-fork"),
            models: None,
            code_restored: false,
            restore_summary: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    let agent = app.agents.get(&id).unwrap();
    assert!(!agent.scrollback.in_batch(), "no batch leaked");
    assert!(!agent.session.loading_replay);
}

#[test]
fn slash_new_uses_worktree_cwd() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let worktree_path = PathBuf::from("/worktree/path");
    app.agents.get_mut(&id).unwrap().session.cwd = worktree_path.clone();
    app.agents.get_mut(&id).unwrap().session.is_worktree = true;

    let effects = dispatch(Action::SendPrompt("/new".into()), &mut app);
    let create = effects
        .iter()
        .find(|e| matches!(e, Effect::CreateSession { .. }));
    assert!(create.is_some(), "expected CreateSession effect");
    match create.unwrap() {
        Effect::CreateSession { cwd, .. } => assert_eq!(cwd, &worktree_path),
        _ => unreachable!(),
    }
    // The new agent (id=1) should inherit is_worktree from the source agent.
    let new_id = AgentId(1);
    assert!(app.agents[&new_id].session.is_worktree);
}

#[test]
fn dispatch_fork_from_welcome_toasts_and_returns_no_effect() {
    let mut app = fork_test_app();
    app.active_view = ActiveView::Welcome;
    let effects = dispatch(Action::Fork(fork_args(None, None)), &mut app);
    assert!(effects.is_empty());
    // No active agent on Welcome, so no toast lands -- but the
    // important property is that no effect / agent was created.
    assert_eq!(app.agents.len(), 1);
}

#[test]
fn dispatch_fork_without_session_id_toasts_and_returns_no_effect() {
    let mut app = fork_test_app();
    // Strip the placeholder session_id so the "still being created"
    // guard fires.
    app.agents.get_mut(&AgentId(0)).unwrap().session.session_id = None;
    let effects = dispatch(Action::Fork(fork_args(None, None)), &mut app);
    assert!(effects.is_empty());
    assert_eq!(app.agents.len(), 1);
    // Toast lives on the agent (not in scrollback).
    let toast = app.agents[&AgentId(0)]
        .toast
        .as_ref()
        .expect("toast should be set");
    assert!(toast.0.contains("still being created"), "got: {}", toast.0);
}

#[test]
fn extensions_cannot_start_a_second_session_during_fork_or_worktree_creation() {
    for worktree in [false, true] {
        let mut app = fork_test_app();
        dispatch(Action::Fork(fork_args(Some(worktree), None)), &mut app);
        let effects = dispatch(
            Action::OpenExtensionsModal {
                tab: crate::views::extensions_modal::ExtensionsTab::McpServers,
                trigger: diagnostics::events::ExtensionsModalTrigger::SlashCommand,
            },
            &mut app,
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::CreateSession { .. }))
        );
        assert!(app.agents[&AgentId(1)].session.pending_extensions_fetch());
    }
}

#[test]
fn startup_fork_from_home_queues_its_initial_prompt_without_a_picker() {
    let mut app = project_picker_app();
    let effects = dispatch(
        Action::StartupForkSession {
            parent_session_id: "parent".into(),
            parent_cwd: Some(app.cwd.clone()),
            new_session_id: None,
        },
        &mut app,
    );
    assert!(matches!(effects.as_slice(), [Effect::ForkSession { .. }]));
    crate::app::root::dispatch::dispatch_initial_prompt(&mut app, "hello".into());
    let agent = &app.agents[&AgentId(0)];
    assert!(agent.question_view.is_none());
    assert_eq!(agent.session.queue_len(), 1);
    assert!(!agent.session.can_create_session());
}

#[test]
fn dispatch_fork_worktree_flag_skips_modal() {
    let mut app = fork_test_app();
    let effects = dispatch(Action::Fork(fork_args(Some(true), None)), &mut app);
    assert!(matches!(
        effects.as_slice(),
        [Effect::CreateWorktreeSession { .. }]
    ));
    assert!(
        app.agents.values().all(|a| a.question_view.is_none()),
        "--worktree must skip the modal"
    );
}

#[test]
fn dispatch_fork_no_worktree_flag_skips_modal() {
    let mut app = fork_test_app();
    let effects = dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);
    assert!(matches!(effects.as_slice(), [Effect::ForkSession { .. }]));
    assert!(
        app.agents.values().all(|a| a.question_view.is_none()),
        "--no-worktree must skip the modal"
    );
}

#[test]
fn dispatch_fork_worktree_flag_non_git_toasts_and_returns_no_effect() {
    // --worktree in a non-git directory must be rejected synchronously
    // rather than waiting for an async WorktreeSessionFailed.
    let mut app = test_app_with_agent();
    // current_branch stays None (no git repo).
    let effects = dispatch(Action::Fork(fork_args(Some(true), None)), &mut app);
    assert!(effects.is_empty(), "must reject synchronously");
    assert_eq!(app.agents.len(), 1, "no placeholder agent created");
    let toast = app.agents[&AgentId(0)]
        .toast
        .as_ref()
        .expect("toast should be set");
    assert!(
        toast.0.contains("not in a git repository"),
        "got: {}",
        toast.0
    );
}

#[test]
fn dispatch_fork_no_flag_non_git_skips_modal_and_forks_without_worktree() {
    // When current_branch is None (not in a git repo), the worktree
    // question is meaningless — skip it and fork with worktree=false.
    let mut app = test_app_with_agent();
    // Do NOT set current_branch — the default None simulates a non-git cwd.
    assert!(app.agents[&AgentId(0)].current_branch.is_none());
    let effects = dispatch(
        Action::Fork(fork_args(None, Some("explore offline"))),
        &mut app,
    );
    // Must skip the modal and emit ForkSession immediately.
    assert!(
        matches!(effects.as_slice(), [Effect::ForkSession { .. }]),
        "non-git cwd must skip modal and emit ForkSession, got {effects:?}"
    );
    assert!(
        app.agents.values().all(|a| a.question_view.is_none()),
        "non-git cwd must not open the modal"
    );
    // Directive must still reach the new agent.
    let new_agent = app.agents.get(&AgentId(1)).expect("fork agent created");
    assert_eq!(
        new_agent.pending_first_prompt.as_deref(),
        Some("explore offline")
    );
}

#[test]
fn dispatch_fork_no_flag_always_opens_question_modal() {
    let mut app = fork_test_app();
    app.fork_worktree_mode = crate::app::root::WorktreeMode::Ask;
    let effects = dispatch(
        Action::Fork(fork_args(None, Some("debug timeout"))),
        &mut app,
    );
    assert!(effects.is_empty(), "no effects until modal answered");
    // No fork agent yet (placeholder construction is deferred).
    assert_eq!(app.agents.len(), 1);
    let qv = app.agents[&AgentId(0)]
        .question_view
        .as_ref()
        .expect("modal must be open");
    match qv.local_kind.as_ref().expect("local_kind must be set") {
        crate::views::question_view::LocalQuestionKind::Fork { directive } => {
            assert_eq!(directive.as_deref(), Some("debug timeout"));
        }
        other => panic!("expected Fork, got {other:?}"),
    }
    // The modal must offer four options: Yes / No / Always / Never.
    assert_eq!(
        qv.questions[0].options.len(),
        4,
        "modal must offer exactly 4 options (Yes/No/Always/Never)"
    );
    let labels: Vec<&str> = qv.questions[0]
        .options
        .iter()
        .map(|o| o.label.as_str())
        .collect();
    assert_eq!(
        labels,
        vec!["Yes", "No", "Always worktree", "Never worktree"]
    );
}

#[test]
fn open_fork_question_refuses_when_existing_question_is_open() {
    let mut app = fork_test_app();
    // Plant an existing question (e.g. an ACP-driven one).
    use crate::views::question_view::QuestionViewState;
    use tools::implementations::grow_build::ask_user_question::{Question, QuestionOption};
    let q = Question {
        question: "existing ACP question?".into(),
        options: vec![QuestionOption {
            label: "ok".into(),
            description: "ok".into(),
            preview: None,
            id: None,
        }],
        multi_select: Some(false),
        recommended_option: None,
        id: None,
    };
    let stashed = app.agents.get_mut(&AgentId(0)).unwrap().prompt.stash();
    app.agents
        .get_mut(&AgentId(0))
        .unwrap()
        .replace_question_view(Some(QuestionViewState::new(
            "existing".into(),
            vec![q],
            stashed,
        )));

    let effects = dispatch(Action::Fork(fork_args(None, None)), &mut app);
    assert!(effects.is_empty());
    // Existing question survives; toast was shown via show_toast.
    let qv = app.agents[&AgentId(0)]
        .question_view
        .as_ref()
        .expect("existing question still present");
    assert_eq!(qv.tool_call_id, "existing");
    assert!(qv.local_kind.is_none(), "must not overwrite ACP question");
}

#[test]
fn dispatch_fork_resolved_no_worktree_emits_fork_effect() {
    let mut app = fork_test_app();
    let effects = dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);
    match effects.as_slice() {
        [
            Effect::ForkSession {
                agent_id,
                parent_session_id,
                parent_cwd,
                parent_is_worktree,
                new_session_id: None,
            },
        ] => {
            assert_eq!(*agent_id, AgentId(1));
            assert_eq!(parent_session_id.0.as_ref(), "test-session");
            assert_eq!(parent_cwd, std::path::Path::new("/tmp"));
            assert!(!*parent_is_worktree);
        }
        other => panic!("expected ForkSession, got {other:?}"),
    }
}

#[test]
fn dispatch_fork_resolved_worktree_reuses_create_worktree_session() {
    let mut app = fork_test_app();
    let effects = dispatch(Action::Fork(fork_args(Some(true), None)), &mut app);
    match effects.as_slice() {
        [
            Effect::CreateWorktreeSession {
                agent_id,
                load_session_id,
                ..
            },
        ] => {
            assert_eq!(*agent_id, AgentId(1));
            assert_eq!(load_session_id.as_deref(), Some("test-session"));
        }
        other => panic!("expected CreateWorktreeSession, got {other:?}"),
    }
}

#[test]
fn dispatch_fork_sets_forked_from_on_new_agent() {
    let mut app = fork_test_app();
    dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);
    let new_agent = app.agents.get(&AgentId(1)).expect("fork agent created");
    assert_eq!(new_agent.session.forked_from, Some(AgentId(0)));
}

/// GBT-4789 — dashboard attach follows the forked child.
#[test]
fn dispatch_fork_repoints_dashboard_attached_agent_to_child() {
    let mut app = fork_test_app();
    ensure_dashboard_state(&mut app);
    app.dashboard.as_mut().unwrap().attached_agent = Some(AgentId(0));

    dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);

    assert!(
        matches!(app.active_view, ActiveView::Agent(id) if id == AgentId(1)),
        "fork must switch active view to the child"
    );
    assert_eq!(
        app.dashboard.as_ref().unwrap().attached_agent,
        Some(AgentId(1)),
        "attached_agent must re-point to the forked child so overlay \
         back-out (Left/Esc/Ctrl+\\) keeps working",
    );
}

/// Fork must not invent dashboard attach when none was set.
#[test]
fn dispatch_fork_without_dashboard_attach_leaves_attached_none() {
    let mut app = fork_test_app();
    ensure_dashboard_state(&mut app);
    assert!(app.dashboard.as_ref().unwrap().attached_agent.is_none());

    dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);

    assert_eq!(
        app.dashboard.as_ref().unwrap().attached_agent,
        None,
        "fork must not enable overlay chrome when the parent was not attached",
    );
}

#[test]
fn dispatch_fork_keeps_stale_attach_on_other_agent() {
    let mut app = fork_test_app();
    insert_placeholder_agent(&mut app, AgentId(1));
    app.next_agent_id = 2;
    ensure_dashboard_state(&mut app);
    app.dashboard.as_mut().unwrap().attached_agent = Some(AgentId(1));

    dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);

    assert!(
        matches!(app.active_view, ActiveView::Agent(id) if id == AgentId(2)),
        "fork must switch active view to the child"
    );
    assert_eq!(
        app.dashboard.as_ref().unwrap().attached_agent,
        Some(AgentId(1)),
        "attach on a different agent must not be re-pointed to the fork child",
    );
}

#[test]
fn dispatch_fork_pushes_parent_marker_with_directive() {
    let mut app = fork_test_app();
    dispatch(
        Action::Fork(fork_args(Some(false), Some("investigate races"))),
        &mut app,
    );
    // Last system block on parent is the fork marker.
    let parent_text = last_system_text(&app, AgentId(0));
    assert!(
        parent_text.contains("Fork requested: investigate races"),
        "parent marker missing or malformed: {parent_text}"
    );
    assert!(
        !parent_text.contains("/forward"),
        "parent marker must not reference /forward: {parent_text}"
    );
}

#[test]
fn dispatch_fork_pushes_parent_marker_without_directive() {
    let mut app = fork_test_app();
    dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);
    // Last system block on parent is the fork marker.
    let parent_text = last_system_text(&app, AgentId(0));
    assert_eq!(parent_text, "Fork requested", "got: {parent_text}");
}

#[test]
fn dispatch_fork_defers_banner_worktree() {
    let mut app = fork_test_app();
    dispatch(Action::Fork(fork_args(Some(true), None)), &mut app);
    let info = app.agents[&AgentId(1)]
        .pending_fork_banner
        .as_ref()
        .expect("pending_fork_banner must be set");
    assert_eq!(info.parent_sid, "test-session");
    assert!(info.worktree, "worktree flag must be true");
}

#[test]
fn dispatch_fork_defers_banner_no_worktree() {
    let mut app = fork_test_app();
    dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);
    let info = app.agents[&AgentId(1)]
        .pending_fork_banner
        .as_ref()
        .expect("pending_fork_banner must be set");
    assert_eq!(info.parent_sid, "test-session");
    assert!(!info.worktree, "worktree flag must be false");
}

#[test]
fn dispatch_fork_stores_full_parent_session_id_in_banner() {
    let mut app = fork_test_app();
    app.agents.get_mut(&AgentId(0)).unwrap().session.session_id = Some("abcdef0123456789".into());
    dispatch(Action::Fork(fork_args(Some(true), None)), &mut app);
    let info = app.agents[&AgentId(1)]
        .pending_fork_banner
        .as_ref()
        .expect("pending_fork_banner must be set");
    assert_eq!(
        info.parent_sid, "abcdef0123456789",
        "full parent session id must be stored (no truncation)"
    );
}

#[test]
fn build_child_fork_marker_worktree_format() {
    let banner = build_child_fork_marker("child-sid", "parent-sid", true, Some("/agents"));
    assert!(
        banner.contains("Session child-sid"),
        "must contain child session id: {banner}"
    );
    assert!(
        banner.contains("forked from parent-sid"),
        "must contain full parent session id: {banner}"
    );
    assert!(
        banner.contains("/agents"),
        "must advertise /agents: {banner}"
    );
    assert!(
        !banner.contains("share cwd"),
        "worktree case must NOT have shared-cwd line: {banner}"
    );
}

#[test]
fn build_child_fork_marker_no_worktree_format() {
    let banner = build_child_fork_marker("child-sid", "parent-sid", false, Some("/agents"));
    let lines: Vec<&str> = banner.split('\n').collect();
    assert_eq!(lines.len(), 2, "expected 2-line banner, got: {banner}");
    assert!(
        lines[0].contains("Session child-sid"),
        "first line must contain child session id: {banner}"
    );
    assert!(
        lines[0].contains("forked from parent-sid"),
        "first line must contain full parent session id: {banner}"
    );
    assert!(
        lines[0].contains("/agents"),
        "first line must advertise /agents: {banner}"
    );
    assert!(
        lines[1].contains("both agents share cwd"),
        "second line must surface shared-cwd caveat: {banner}"
    );
}

/// With the dashboard feature flag off, the banner must not advertise
/// `/agents` (the command is refused when disabled) but still carry
/// the session ids and the shared-cwd caveat.
#[test]
fn build_child_fork_marker_omits_dashboard_tip_when_disabled() {
    let banner = build_child_fork_marker("child-sid", "parent-sid", false, None);
    assert!(
        !banner.contains("/agents"),
        "must NOT advertise /agents when the flag is off: {banner}"
    );
    assert!(
        banner.contains("Session child-sid"),
        "must contain child session id: {banner}"
    );
    assert!(
        banner.contains("forked from parent-sid"),
        "must contain full parent session id: {banner}"
    );
    assert!(
        banner.contains("both agents share cwd"),
        "shared-cwd caveat must survive without the tip: {banner}"
    );
}

/// In minimal mode the caller passes `/resume` (the dashboard is refused
/// there but the session picker works) — the banner must advertise it and
/// never mention `/agents`.
#[test]
fn build_child_fork_marker_minimal_mode_advertises_resume() {
    let banner = build_child_fork_marker("child-sid", "parent-sid", false, Some("/resume"));
    assert!(
        banner.contains("use /resume to switch between sessions"),
        "must advertise /resume in minimal mode: {banner}"
    );
    assert!(
        !banner.contains("/agents"),
        "must NOT advertise /agents in minimal mode: {banner}"
    );
}

#[test]
fn dispatch_fork_pushes_progress_message_worktree() {
    let mut app = fork_test_app();
    dispatch(Action::Fork(fork_args(Some(true), None)), &mut app);
    let progress = app.agents[&AgentId(1)].session.live_status(100);
    assert_eq!(progress.as_deref(), Some("Creating worktree\u{2026}"));
    assert!(
        app.agents[&AgentId(1)].scrollback.is_empty(),
        "transient progress must not become immutable transcript history"
    );
}

#[test]
fn dispatch_fork_stashes_directive_in_pending_first_prompt() {
    let mut app = fork_test_app();
    dispatch(
        Action::Fork(fork_args(Some(false), Some("first prompt text"))),
        &mut app,
    );
    let new_agent = app.agents.get(&AgentId(1)).unwrap();
    assert_eq!(
        new_agent.pending_first_prompt.as_deref(),
        Some("first prompt text")
    );
}

#[test]
fn dispatch_fork_inherits_appearance_and_plugin_visibility() {
    let mut app = fork_test_app();
    // Tweak app-level state so we can verify the sweep applied it.
    app.appearance.prompt.compact = true;
    app.appearance.disable_plugins = true;
    dispatch(Action::Fork(fork_args(Some(false), None)), &mut app);
    let new_agent = app.agents.get(&AgentId(1)).unwrap();
    assert!(new_agent.prompt.compact());
    assert!(
        new_agent
            .prompt
            .slash_controller
            .registry()
            .get("usage")
            .is_some()
    );
}

#[test]
fn dispatch_fork_answered_re_dispatches_to_dispatch_fork_resolved() {
    let mut app = fork_test_app();
    let effects = dispatch(
        Action::ForkAnswered {
            worktree: false,
            directive: Some("answered directive".into()),
            persist_mode: None,
        },
        &mut app,
    );
    assert!(matches!(effects.as_slice(), [Effect::ForkSession { .. }]));
    let new_agent = app.agents.get(&AgentId(1)).expect("fork created");
    assert_eq!(
        new_agent.pending_first_prompt.as_deref(),
        Some("answered directive")
    );
}

/// `Action::ForkAnswered { worktree: true, .. }` produces the
/// `CreateWorktreeSession` effect (the "Yes" submit path).
#[test]
fn dispatch_fork_answered_worktree_true_emits_create_worktree_session() {
    let mut app = fork_test_app();
    let effects = dispatch(
        Action::ForkAnswered {
            worktree: true,
            directive: None,
            persist_mode: None,
        },
        &mut app,
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::CreateWorktreeSession { .. }]
    ));
}

/// `Action::ForkAnswered { worktree: false, .. }` produces the
/// `ForkSession` effect (the "No" submit path).
#[test]
fn dispatch_fork_answered_worktree_false_emits_fork_session() {
    let mut app = fork_test_app();
    let effects = dispatch(
        Action::ForkAnswered {
            worktree: false,
            directive: None,
            persist_mode: None,
        },
        &mut app,
    );
    assert!(matches!(effects.as_slice(), [Effect::ForkSession { .. }]));
}

#[test]
fn dispatch_fork_worktree_mode_always_skips_modal_and_creates_worktree() {
    let mut app = fork_test_app();
    app.fork_worktree_mode = crate::app::root::WorktreeMode::Always;
    let effects = dispatch(Action::Fork(fork_args(None, None)), &mut app);
    assert!(
        app.agents[&AgentId(0)].question_view.is_none(),
        "modal must not open when fork_worktree_mode is Always"
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateWorktreeSession { .. })),
        "expected CreateWorktreeSession, got {effects:?}"
    );
}

#[test]
fn dispatch_fork_worktree_mode_never_skips_modal_and_forks_in_cwd() {
    let mut app = fork_test_app();
    app.fork_worktree_mode = crate::app::root::WorktreeMode::Never;
    let effects = dispatch(Action::Fork(fork_args(None, None)), &mut app);
    assert!(
        app.agents[&AgentId(0)].question_view.is_none(),
        "modal must not open when fork_worktree_mode is Never"
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::ForkSession { .. })),
        "expected ForkSession, got {effects:?}"
    );
}

#[test]
fn dispatch_fork_answered_with_persist_always_updates_mode_and_emits_effect() {
    let mut app = fork_test_app();
    app.fork_worktree_mode = crate::app::root::WorktreeMode::Ask;
    let effects = dispatch(
        Action::ForkAnswered {
            worktree: true,
            directive: None,
            persist_mode: Some(crate::app::root::WorktreeMode::Always),
        },
        &mut app,
    );
    assert_eq!(
        app.fork_worktree_mode,
        crate::app::root::WorktreeMode::Always
    );
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::PersistWorktreeMode {
                config_key: "fork_worktree_mode",
                ..
            }
        )),
        "expected PersistWorktreeMode with config_key fork_worktree_mode"
    );
}

#[test]
fn dispatch_new_session_answered_no_worktree_does_not_cancel_old_turn() {
    let mut app = new_session_test_app();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;
    let effects = dispatch(
        Action::NewSessionAnswered {
            worktree: false,
            persist_mode: None,
        },
        &mut app,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. })),
        "expected CreateSession, got {effects:?}"
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::CancelTurn { .. }))
    );
    assert!(
        app.agents[&id].session.state.is_turn_running(),
        "old agent's turn must remain running"
    );
}

#[test]
fn dispatch_new_session_answered_worktree_does_not_cancel_old_turn() {
    let mut app = new_session_test_app();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.state = AgentState::TurnRunning;
    let effects = dispatch(
        Action::NewSessionAnswered {
            worktree: true,
            persist_mode: None,
        },
        &mut app,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateWorktreeSession { .. })),
        "expected CreateWorktreeSession, got {effects:?}"
    );
    // Old agent's turn must still be running.
    assert!(
        app.agents[&id].session.state.is_turn_running(),
        "old agent's turn must remain running"
    );
}

#[test]
fn dispatch_new_session_worktree_mode_always_skips_modal_and_creates_worktree() {
    let mut app = new_session_test_app();
    app.new_session_worktree_mode = crate::app::root::WorktreeMode::Always;
    let effects = dispatch(Action::NewSession, &mut app);
    assert!(
        app.agents[&AgentId(0)].question_view.is_none(),
        "modal must not open when new_session_worktree_mode is Always"
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateWorktreeSession { .. })),
        "expected CreateWorktreeSession, got {effects:?}"
    );
}

#[test]
fn dispatch_new_session_worktree_mode_never_skips_modal_and_creates_in_cwd() {
    let mut app = new_session_test_app();
    app.new_session_worktree_mode = crate::app::root::WorktreeMode::Never;
    let effects = dispatch(Action::NewSession, &mut app);
    assert!(
        app.agents[&AgentId(0)].question_view.is_none(),
        "modal must not open when new_session_worktree_mode is Never"
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. })),
        "expected CreateSession, got {effects:?}"
    );
}

#[test]
fn fork_session_ready_emits_load_session_with_new_id() {
    let mut app = fork_test_app();
    // Plant a placeholder fork agent (mirroring what dispatch_fork
    // would do).
    insert_placeholder_agent(&mut app, AgentId(1));
    app.agents.get_mut(&AgentId(1)).unwrap().session.session_id = None;
    let effects = dispatch(
        Action::TaskComplete(TaskResult::ForkSessionReady {
            agent_id: AgentId(1),
            new_session_id: "new-sid-123".into(),
            cwd: PathBuf::from("/tmp/forked"),
        }),
        &mut app,
    );
    match effects.as_slice() {
        [
            Effect::LoadSession {
                agent_id,
                session_id,
                session_cwd,
            },
        ] => {
            assert_eq!(*agent_id, AgentId(1));
            assert_eq!(session_id, "new-sid-123");
            assert_eq!(
                session_cwd.as_deref(),
                Some(std::path::Path::new("/tmp/forked"))
            );
        }
        other => panic!("expected LoadSession, got {other:?}"),
    }
    // session_id was eagerly adopted on the placeholder.
    assert_eq!(
        app.agents[&AgentId(1)]
            .session
            .session_id
            .as_ref()
            .unwrap()
            .0
            .as_ref(),
        "new-sid-123"
    );
    assert!(app.agents[&AgentId(1)].session.loading_replay);
    assert_eq!(
        app.agents[&AgentId(1)].prompt.file_search.root(),
        std::path::Path::new("/tmp/forked"),
        "the fork's UI-derived file index must follow the adopted session cwd"
    );
}

#[test]
fn fork_session_failed_pushes_turn_failed_block() {
    let mut app = fork_test_app();
    insert_placeholder_agent(&mut app, AgentId(1));
    let effects = dispatch(
        Action::TaskComplete(TaskResult::ForkSessionFailed {
            agent_id: AgentId(1),
            error: "shell oops".into(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    // The placeholder agent stays in app.agents (no rollback).
    assert!(app.agents.contains_key(&AgentId(1)));
}

#[test]
fn translate_local_submit_yes_returns_worktree_true_action() {
    use crate::views::question_view::{LocalQuestionKind, QuestionViewState};
    use tools::implementations::grow_build::ask_user_question::{Question, QuestionOption};
    let q = Question {
        question: "?".into(),
        options: (0..2)
            .map(|i| QuestionOption {
                label: format!("opt{i}"),
                description: String::new(),
                preview: None,
                id: None,
            })
            .collect(),
        multi_select: Some(false),
        recommended_option: None,
        id: None,
    };
    let mut state = QuestionViewState::new(
        "x".into(),
        vec![q],
        crate::views::prompt_widget::StashedPrompt::default(),
    )
    .with_local_kind(LocalQuestionKind::Fork {
        directive: Some("d".into()),
    });
    // Set selection to option 0 ("Yes" in production).
    state.selections[0] = crate::views::question_view::QuestionSelection::Single(Some(0));
    let kind = state.local_kind.take().unwrap();
    let outcome = crate::app::agent_view::translate_local_submit_for_test(&state, kind, false);
    match outcome {
        crate::app::root::InputOutcome::Action(Action::ForkAnswered {
            worktree,
            directive,
            persist_mode,
        }) => {
            assert!(worktree);
            assert_eq!(directive.as_deref(), Some("d"));
            assert!(persist_mode.is_none());
        }
        other => panic!("expected ForkAnswered, got {other:?}"),
    }
}

#[test]
fn translate_local_submit_no_returns_worktree_false_action() {
    use crate::views::question_view::{LocalQuestionKind, QuestionViewState};
    use tools::implementations::grow_build::ask_user_question::{Question, QuestionOption};
    let q = Question {
        question: "?".into(),
        options: (0..2)
            .map(|_| QuestionOption {
                label: "opt".into(),
                description: String::new(),
                preview: None,
                id: None,
            })
            .collect(),
        multi_select: Some(false),
        recommended_option: None,
        id: None,
    };
    let mut state = QuestionViewState::new(
        "x".into(),
        vec![q],
        crate::views::prompt_widget::StashedPrompt::default(),
    )
    .with_local_kind(LocalQuestionKind::Fork { directive: None });
    // Option 1 = "No" -> worktree=false.
    state.selections[0] = crate::views::question_view::QuestionSelection::Single(Some(1));
    let kind = state.local_kind.take().unwrap();
    let outcome = crate::app::agent_view::translate_local_submit_for_test(&state, kind, false);
    match outcome {
        crate::app::root::InputOutcome::Action(Action::ForkAnswered {
            worktree,
            directive,
            persist_mode,
        }) => {
            assert!(!worktree);
            assert!(directive.is_none());
            assert!(persist_mode.is_none());
        }
        other => panic!("expected ForkAnswered, got {other:?}"),
    }
}

#[test]
fn translate_local_submit_always_returns_persist_always_for_fork() {
    use crate::views::question_view::{LocalQuestionKind, QuestionViewState};
    use tools::implementations::grow_build::ask_user_question::{Question, QuestionOption};
    let q = Question {
        question: "?".into(),
        options: (0..4)
            .map(|i| QuestionOption {
                label: format!("opt{i}"),
                description: String::new(),
                preview: None,
                id: None,
            })
            .collect(),
        multi_select: Some(false),
        recommended_option: None,
        id: None,
    };
    let mut state = QuestionViewState::new(
        "x".into(),
        vec![q],
        crate::views::prompt_widget::StashedPrompt::default(),
    )
    .with_local_kind(LocalQuestionKind::Fork { directive: None });
    state.selections[0] = crate::views::question_view::QuestionSelection::Single(Some(2));
    let kind = state.local_kind.take().unwrap();
    let outcome = crate::app::agent_view::translate_local_submit_for_test(&state, kind, false);
    match outcome {
        crate::app::root::InputOutcome::Action(Action::ForkAnswered {
            worktree,
            persist_mode,
            ..
        }) => {
            assert!(worktree);
            assert_eq!(persist_mode, Some(crate::app::root::WorktreeMode::Always));
        }
        other => panic!("expected ForkAnswered with persist Always, got {other:?}"),
    }
}

#[test]
fn translate_local_submit_never_returns_persist_never_for_fork() {
    use crate::views::question_view::{LocalQuestionKind, QuestionViewState};
    use tools::implementations::grow_build::ask_user_question::{Question, QuestionOption};
    let q = Question {
        question: "?".into(),
        options: (0..4)
            .map(|i| QuestionOption {
                label: format!("opt{i}"),
                description: String::new(),
                preview: None,
                id: None,
            })
            .collect(),
        multi_select: Some(false),
        recommended_option: None,
        id: None,
    };
    let mut state = QuestionViewState::new(
        "x".into(),
        vec![q],
        crate::views::prompt_widget::StashedPrompt::default(),
    )
    .with_local_kind(LocalQuestionKind::Fork { directive: None });
    state.selections[0] = crate::views::question_view::QuestionSelection::Single(Some(3));
    let kind = state.local_kind.take().unwrap();
    let outcome = crate::app::agent_view::translate_local_submit_for_test(&state, kind, false);
    match outcome {
        crate::app::root::InputOutcome::Action(Action::ForkAnswered {
            worktree,
            persist_mode,
            ..
        }) => {
            assert!(!worktree);
            assert_eq!(persist_mode, Some(crate::app::root::WorktreeMode::Never));
        }
        other => panic!("expected ForkAnswered with persist Never, got {other:?}"),
    }
}

#[test]
fn handle_ask_user_question_pushes_system_block_when_displaced_local_fork_modal() {
    use crate::scrollback::block::RenderBlock;
    use crate::views::question_view::{LocalQuestionKind, QuestionViewState};
    use tools::implementations::grow_build::ask_user_question::{Question, QuestionOption};

    let mut app = fork_test_app();
    let id = AgentId(0);
    // Plant a local fork modal on the active agent.
    let stashed = app.agents.get_mut(&id).unwrap().prompt.stash();
    let q = Question {
        question: "fork worktree?".into(),
        options: vec![QuestionOption {
            label: "yes".into(),
            description: "y".into(),
            preview: None,
            id: None,
        }],
        multi_select: Some(false),
        recommended_option: None,
        id: None,
    };
    app.agents.get_mut(&id).unwrap().replace_question_view(Some(
        QuestionViewState::new("local-fork".into(), vec![q], stashed).with_local_kind(
            LocalQuestionKind::Fork {
                directive: Some("dropped".into()),
            },
        ),
    ));
    let scrollback_len_before = app.agents[&id].scrollback.len();

    // Drive the real production runtime event handler.
    let handled = crate::app::runtime_handler::handle_runtime_event(
        grow_runtime::RuntimeEventEnvelope::global(
            grow_runtime::RuntimeEvent::InteractionRequested(
                grow_runtime::events::InteractionPrompt::AskUser {
                    interaction_id: "acp-driven-question".into(),
                    conversation_id: "test-session".into(),
                    prompt: "ACP-driven question".into(),
                    questions: serde_json::json!([{
                        "question": "ACP-driven question",
                        "options": [{
                            "label": "ok",
                            "description": "ok"
                        }],
                        "multi_select": false
                    }]),
                    expires_at: None,
                },
            ),
        ),
        &mut app,
    );
    assert!(handled, "handler must return true (question accepted)");

    // The new ACP question replaced the local fork modal.
    let qv = app.agents[&id]
        .question_view
        .as_ref()
        .expect("new ACP question must be active");
    assert_eq!(qv.tool_call_id, "acp-driven-question");
    assert!(
        qv.local_kind.is_none(),
        "ACP-driven question must not have local_kind set"
    );
    // The displaced local modal explains why the question disappeared.
    let last = app.agents[&id]
        .scrollback
        .get(app.agents[&id].scrollback.len() - 1)
        .expect("scrollback should have a new entry");
    match &last.block {
        RenderBlock::Notice(sys) => {
            assert_eq!(sys.text, "/fork cancelled because another question opened.")
        }
        other => panic!("expected System block, got {other:?}"),
    }
    assert_eq!(
        app.agents[&id].scrollback.len(),
        scrollback_len_before + 1,
        "exactly one system block pushed"
    );
}

fn failed_fork_test_app() -> (AppView, tempfile::TempDir) {
    let drafts = tempfile::tempdir().expect("isolated draft store");
    let mut app = fork_test_app();
    app.local_drafts = crate::local_drafts::LocalDraftRuntime::with_test_root(drafts.path().into());
    (app, drafts)
}

fn failed_fork_request(app: &mut AppView, worktree: bool, directive: Option<&str>) -> AgentId {
    let effects = dispatch(Action::Fork(fork_args(Some(worktree), directive)), app);
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::ForkSession { agent_id, .. }
            | Effect::CreateWorktreeSession { agent_id, .. } => Some(*agent_id),
            _ => None,
        })
        .expect("fork must allocate its actual placeholder")
}

#[test]
fn failed_fork_empty_placeholder_returns_to_source_with_original_attachment() {
    for worktree in [false, true] {
        for attached in [false, true] {
            let (mut app, _drafts) = failed_fork_test_app();
            let source = AgentId(0);
            if attached {
                dispatch_open_dashboard(&mut app);
                dispatch_dashboard_attach(
                    &mut app,
                    crate::views::dashboard::DashboardRowId::TopLevel(source),
                );
            }
            let failed = failed_fork_request(&mut app, worktree, None);
            let result = if worktree {
                TaskResult::WorktreeSessionFailed {
                    agent_id: failed,
                    error: "no worktree".into(),
                }
            } else {
                TaskResult::ForkSessionFailed {
                    agent_id: failed,
                    error: "copy failed".into(),
                }
            };
            let effects = dispatch(Action::TaskComplete(result), &mut app);
            assert!(effects.is_empty());
            assert!(!app.agents.contains_key(&failed));
            assert_eq!(app.active_view, ActiveView::Agent(source));
            assert_eq!(
                app.agents[&source]
                    .session
                    .session_id
                    .as_ref()
                    .unwrap()
                    .0
                    .as_ref(),
                "test-session"
            );
            if attached {
                assert_eq!(app.dashboard.as_ref().unwrap().attached_agent, Some(source));
            }
        }
    }
}

#[test]
fn failed_fork_directive_is_a_closable_draft_without_a_startup_spinner() {
    for worktree in [false, true] {
        let (mut app, _drafts) = failed_fork_test_app();
        let failed = failed_fork_request(&mut app, worktree, Some("keep this fork directive"));
        let agent = app.agents.get_mut(&failed).unwrap();
        agent.session.prompt_history_loading = true;
        agent.session.update_mcp_init_progress(0, 0);
        let result = if worktree {
            TaskResult::WorktreeSessionFailed {
                agent_id: failed,
                error: "no worktree".into(),
            }
        } else {
            TaskResult::ForkSessionFailed {
                agent_id: failed,
                error: "copy failed".into(),
            }
        };
        dispatch(Action::TaskComplete(result), &mut app);
        let agent = &app.agents[&failed];
        assert_eq!(agent.prompt.text(), "keep this fork directive");
        assert!(agent.pending_first_prompt.is_none());
        assert!(agent.session.state.is_idle());
        assert!(!agent.session.loading_replay);
        assert!(!agent.session.prompt_history_loading);
        assert!(agent.session.mcp_init_progress().is_none());
        assert_eq!(
            agent.generated_session_title.as_deref(),
            Some("Fork failed")
        );
        assert!(dispatch_sessions_confirm_close(&mut app, failed).is_empty());
        assert!(!app.agents.contains_key(&failed));
        assert!(app.agents.contains_key(&AgentId(0)));
    }
}

#[test]
fn failed_fork_background_cleanup_and_bound_replacement_keep_current_ownership() {
    let (mut app, _drafts) = failed_fork_test_app();
    let failed = failed_fork_request(&mut app, false, None);
    let peer = AgentId(2);
    insert_placeholder_agent(&mut app, peer);
    switch_to_agent(&mut app, peer, SwitchCause::Picker);
    dispatch(
        Action::TaskComplete(TaskResult::ForkSessionFailed {
            agent_id: failed,
            error: "late".into(),
        }),
        &mut app,
    );
    assert!(!app.agents.contains_key(&failed));
    assert_eq!(app.active_view, ActiveView::Agent(peer));

    let (mut app, _drafts) = failed_fork_test_app();
    let id = failed_fork_request(&mut app, false, None);
    let agent = app.agents.get_mut(&id).unwrap();
    agent.bind_session_id(event_model::SessionId::new("replacement"));
    agent.session.state = AgentState::TurnRunning;
    dispatch(
        Action::TaskComplete(TaskResult::ForkSessionFailed {
            agent_id: id,
            error: "stale failure".into(),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.state.is_turn_running());
    assert_eq!(
        app.agents[&id]
            .session
            .session_id
            .as_ref()
            .unwrap()
            .0
            .as_ref(),
        "replacement"
    );
}

#[test]
fn failed_fork_keeps_both_directive_and_later_composer_input_without_execution() {
    let (mut app, _drafts) = failed_fork_test_app();
    let id = failed_fork_request(&mut app, false, Some("original directive"));
    app.agents
        .get_mut(&id)
        .unwrap()
        .prompt
        .set_text("later draft");
    let effects = dispatch(
        Action::TaskComplete(TaskResult::ForkSessionFailed {
            agent_id: id,
            error: "copy failed".into(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    let agent = &app.agents[&id];
    assert_eq!(agent.prompt.text(), "later draft");
    assert_eq!(
        agent.session.pending_prompts.front().unwrap().text,
        "original directive"
    );
    assert!(agent.pending_first_prompt.is_none());
    assert!(agent.session.state.is_idle());
}

#[test]
fn failed_worktree_fork_keeps_directive_after_source_close_ack() {
    let (mut app, _drafts) = failed_fork_test_app();
    let source = AgentId(0);
    let failed = failed_fork_request(&mut app, true, Some("keep after source closes"));
    let effects = dispatch_sessions_confirm_close(&mut app, source);
    let Effect::CloseSession {
        agent_id,
        session_id,
        binding_epoch,
    } = effects.into_iter().next().unwrap()
    else {
        panic!("source close must reach runtime")
    };
    dispatch(
        Action::TaskComplete(TaskResult::SessionCloseResolved {
            agent_id,
            session_id,
            binding_epoch,
            result: Ok(()),
        }),
        &mut app,
    );
    assert!(!app.agents.contains_key(&source));
    assert!(app.agents[&failed].session.forked_from.is_none());
    dispatch(
        Action::TaskComplete(TaskResult::WorktreeSessionFailed {
            agent_id: failed,
            error: "worktree failed after source close".into(),
        }),
        &mut app,
    );
    assert_eq!(app.active_view, ActiveView::Agent(failed));
    assert_eq!(
        app.agents[&failed].prompt.text(),
        "keep after source closes"
    );
    assert!(app.agents[&failed].pending_first_prompt.is_none());
    assert_eq!(
        app.agents[&failed].generated_session_title.as_deref(),
        Some("Fork failed")
    );
    assert!(dispatch_sessions_confirm_close(&mut app, failed).is_empty());
    assert!(app.agents.is_empty());
    assert_eq!(app.active_view, ActiveView::Welcome);
}

#[test]
fn failed_fork_initial_replay_keeps_unsubmitted_directive_without_deleting_copy() {
    let (mut app, _drafts) = failed_fork_test_app();
    let id = failed_fork_request(&mut app, false, Some("directive before replay"));
    dispatch(
        Action::TaskComplete(TaskResult::ForkSessionReady {
            agent_id: id,
            new_session_id: event_model::SessionId::new("copied-before-load-failure"),
            cwd: PathBuf::from("/tmp"),
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.loading_replay);
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionLoadFailed {
            agent_id: id,
            session_id: event_model::SessionId::new("copied-before-load-failure"),
            error: "initial replay failed".into(),
        }),
        &mut app,
    );
    assert!(
        effects.is_empty(),
        "failed replay cannot delete a committed copy"
    );
    assert_eq!(app.agents[&id].prompt.text(), "directive before replay");
    assert!(app.agents[&id].session.session_id.is_none());
    assert!(!app.agents[&id].session.loading_replay);
    assert!(app.agents[&id].pending_first_prompt.is_none());
    assert_eq!(
        app.agents[&id].generated_session_title.as_deref(),
        Some("Fork failed")
    );
}
