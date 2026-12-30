//! Tests for session create, exit, trust, startup actions, worktree creation, and cloud lifecycle.
use super::*;
use crate::app::root::InputOutcome;
/// Simulate a release-stamped build so folder-trust is active (a local/dev
/// build auto-trusts and persists nothing). Mirrors this module's raw env idiom.
fn simulate_release_build() {
    unsafe { std::env::set_var(version::TEST_VERSION_ENV, "0.0.0-sim") };
}
#[test]
fn chip_submit_without_session_keeps_chips_and_does_not_send() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.session_id = None;
        agent.apply_follow_ups("resp-1".into(), "p1", vec!["Summarize".into()]);
        assert!(agent.follow_ups.is_some(), "precondition: chips shown");
    }
    let effects = dispatch(Action::SubmitFollowUp("Summarize".into()), &mut app);
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::SendPrompt { .. })),
        "an unbound-session submit must emit no SendPrompt, got {effects:?}"
    );
    assert!(
        app.agents[&id].follow_ups.is_some(),
        "an unbound-session submit must NOT clear the chips"
    );
}
#[test]
fn send_prompt_without_session_queues_but_no_effect() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.session_id = None;
    let effects = dispatch(Action::SendPrompt("hello".into()), &mut app);
    assert!(effects.is_empty());
    assert_eq!(app.agents[&id].session.queue_len(), 1);
    assert_eq!(app.agents[&id].session.pending_prompts[0].text, "hello");
}
#[test]
fn session_created_sets_session_id() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.session_id = None;
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: "new-session-123".into(),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert_eq!(effects.len(), 4);
    assert!(matches!(
        &effects[0],
        Effect::FetchPromptHistory { session_id, .. } if session_id == "new-session-123"
    ));
    assert!(matches!(&effects[1], Effect::FetchSessionAgentName { .. }));
    assert!(matches!(
        &effects[2],
        Effect::RefreshAvailableCommands { .. }
    ));
    assert!(matches!(&effects[3], Effect::RegisterActiveSession { .. }));
    assert_eq!(
        app.agents[&id]
            .session
            .session_id
            .as_ref()
            .map(|s| s.0.as_ref()),
        Some("new-session-123")
    );
}

#[test]
fn session_created_models_do_not_overwrite_new_session_default() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.session_id = None;
    app.models = Some(grow_runtime::types::SessionModelState::new(
        grow_runtime::types::ModelId::new("future-default"),
        vec![grow_runtime::types::ModelInfo::new(
            grow_runtime::types::ModelId::new("future-default"),
            "Future Default",
        )],
    ))
    .into();

    let _ = dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: "exact-session".into(),
            models: Some(grow_runtime::types::SessionModelState::new(
                grow_runtime::types::ModelId::new("exact-current"),
                vec![grow_runtime::types::ModelInfo::new(
                    grow_runtime::types::ModelId::new("exact-current"),
                    "Exact Current",
                )],
            )),
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );

    assert_eq!(
        app.models.current_model_id_str(),
        Some("future-default"),
        "a session response cannot rewrite the process new-session template"
    );
    assert_eq!(
        app.agents[&id].session.models.current_model_id_str(),
        Some("exact-current")
    );
}
/// All System-block texts in an agent's scrollback, in order.
fn all_system_texts(app: &AppView, id: AgentId) -> Vec<String> {
    let sb = &app.agents[&id].scrollback;
    (0..sb.len())
        .filter_map(|i| match &sb.get(i).expect("index in range").block {
            RenderBlock::Notice(sys) => Some(sys.text.clone()),
            _ => None,
        })
        .collect()
}
/// In minimal mode the `/new` session banner must advertise `/resume`, not
/// `/agents` — the dashboard command is refused there, while the
/// `/resume` session picker works. Deterministic regardless of the
/// dashboard feature flag: the minimal branch of
/// `session_switch_hint_command` never consults it.
#[test]
fn session_created_banner_advertises_resume_in_minimal_mode() {
    let mut app = test_app_with_agent();
    app.screen_mode = crate::app::ScreenMode::Minimal;
    let id = AgentId(1);
    let mut session = make_test_agent_session(&app, id, "unused");
    session.session_id = None;
    session.created_via_new = true;
    app.agents
        .insert(id, AgentView::new(session, ScrollbackState::new()));
    dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: "new-session-123".into(),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    let texts = all_system_texts(&app, id);
    let banner = texts
        .iter()
        .find(|t| t.contains("switch between sessions"))
        .unwrap_or_else(|| panic!("expected a session-switch banner, got: {texts:?}"));
    assert!(
        banner.contains("Session new-session-123 \u{2014} use /resume to switch between sessions"),
        "minimal mode must advertise /resume: {banner}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("/agents")),
        "minimal mode must NOT advertise /agents: {texts:?}"
    );
}
#[test]
fn global_cancel_subagents_pref_skips_panel_without_session_override() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let agent = app.agents.get_mut(&id).unwrap();
        agent.session.state = AgentState::TurnRunning;
        agent
            .session
            .subagent_sessions
            .insert("child-1".into(), make_test_subagent("child-1", "sa-1"));
    }
    app.current_ui.cancel_subagents_on_turn_cancel = Some("always_continue".into());
    let effects = dispatch(Action::CancelTurn, &mut app);
    assert!(app.agents[&id].cancel_turn_view.is_none());
    assert!(matches!(
        effects.as_slice(),
        [Effect::CancelTurn {
            cancel_subagents: false,
            ..
        }]
    ));
}
#[test]
fn new_worktree_session_creates_agent_and_returns_effect() {
    let mut app = test_app_git();
    let effects = dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    assert_eq!(effects.len(), 1);
    assert!(matches!(effects[0], Effect::CreateWorktreeSession { .. }));
    assert!(matches!(app.active_view, ActiveView::Agent(AgentId(0))));
    assert!(app.agents.contains_key(&AgentId(0)));
    assert_eq!(app.agents[&AgentId(0)].scrollback.len(), 0);
    assert!(matches!(
        app.agents[&AgentId(0)].session.state,
        AgentState::CommandRunning { .. }
    ));
}
#[test]
fn worktree_session_created_sets_session_and_cwd() {
    let mut app = test_app_git();
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);
    let worktree_path = PathBuf::from("/tmp/grow-worktrees/pager-123");
    let session_cwd = worktree_path.clone();
    let effects = dispatch(
        Action::TaskComplete(TaskResult::WorktreeSessionCreated {
            agent_id: id,
            session_id: event_model::SessionId::new("wt-session-1"),
            worktree_path: worktree_path.clone(),
            session_cwd: session_cwd.clone(),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::FetchPromptHistory { .. }))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::FetchSessionAgentName { .. }))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::RegisterActiveSession { .. }))
    );
    assert_eq!(
        app.agents[&id]
            .session
            .session_id
            .as_ref()
            .map(|s| s.0.as_ref()),
        Some("wt-session-1")
    );
    assert_eq!(app.agents[&id].session.cwd, session_cwd);
    assert_eq!(app.agents[&id].scrollback.len(), 1);
    assert!(app.agents[&id].session.state.is_idle());
}

#[test]
fn worktree_session_models_do_not_overwrite_new_session_default() {
    let mut app = test_app_git();
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);
    app.models = Some(grow_runtime::types::SessionModelState::new(
        grow_runtime::types::ModelId::new("future-default"),
        vec![grow_runtime::types::ModelInfo::new(
            grow_runtime::types::ModelId::new("future-default"),
            "Future Default",
        )],
    ))
    .into();
    let path = PathBuf::from("/tmp/grow-worktrees/model-state");

    let _ = dispatch(
        Action::TaskComplete(TaskResult::WorktreeSessionCreated {
            agent_id: id,
            session_id: event_model::SessionId::new("worktree-exact"),
            worktree_path: path.clone(),
            session_cwd: path,
            models: Some(grow_runtime::types::SessionModelState::new(
                grow_runtime::types::ModelId::new("exact-current"),
                vec![grow_runtime::types::ModelInfo::new(
                    grow_runtime::types::ModelId::new("exact-current"),
                    "Exact Current",
                )],
            )),
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );

    assert_eq!(app.models.current_model_id_str(), Some("future-default"));
    assert_eq!(
        app.agents[&id].session.models.current_model_id_str(),
        Some("exact-current")
    );
}

#[test]
fn worktree_session_preserves_subdirectory_offset() {
    let mut app = test_app();
    app.cwd = PathBuf::from("/repo/crates/codegen/pager");
    app.cwd_has_git_ancestor = true;
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);
    let worktree_root = PathBuf::from("/home/user/.grow/worktrees/repo/pager-123");
    let session_cwd = worktree_root.join("crates/codegen/pager");
    let effects = dispatch(
        Action::TaskComplete(TaskResult::WorktreeSessionCreated {
            agent_id: id,
            session_id: event_model::SessionId::new("wt-nested-1"),
            worktree_path: worktree_root.clone(),
            session_cwd: session_cwd.clone(),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::FetchPromptHistory { .. }))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::RegisterActiveSession { .. }))
    );
    assert_eq!(app.agents[&id].session.cwd, session_cwd);
    assert_ne!(app.agents[&id].session.cwd, worktree_root);
}
#[test]
fn worktree_session_failed_without_session_returns_to_welcome() {
    let mut app = test_app_git();
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);
    assert!(app.agents.contains_key(&id));
    assert!(matches!(app.active_view, ActiveView::Agent(AgentId(0))));
    let error_msg = "worktree creation failed: not a git repo";
    let effects = dispatch(
        Action::TaskComplete(TaskResult::WorktreeSessionFailed {
            agent_id: id,
            error: error_msg.into(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(!app.agents.contains_key(&id));
    assert!(matches!(app.active_view, ActiveView::Welcome));
    assert!(
        app.startup_warnings
            .iter()
            .any(|w| w.message.contains(error_msg)),
        "expected warning containing the error message"
    );
}
#[test]
fn worktree_session_failed_with_fork_parent_keeps_agent() {
    let mut app = test_app_git();
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.forked_from = Some(AgentId(99));
    let error_msg = "worktree creation failed: permission denied";
    let effects = dispatch(
        Action::TaskComplete(TaskResult::WorktreeSessionFailed {
            agent_id: id,
            error: error_msg.into(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(app.agents.contains_key(&id));
    assert!(app.agents[&id].session.state.is_idle());
    let entry = app.agents[&id].scrollback.entry(0).unwrap();
    match &entry.block {
        RenderBlock::SessionEvent(block) => match &block.event {
            SessionEvent::TurnFailed { error, .. } => {
                assert_eq!(error, error_msg);
            }
            other => panic!("expected TurnFailed, got {other:?}"),
        },
        other => panic!("expected SessionEvent block, got {other:?}"),
    }
}
#[test]
fn new_worktree_session_rejects_non_git_cwd() {
    let mut app = test_app();
    let effects = dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(app.agents.is_empty());
    assert!(matches!(app.active_view, ActiveView::Welcome));
    let warning = app
        .startup_warnings
        .iter()
        .find(|warning| warning.message.contains("Not inside a git repository"))
        .expect("expected git-repo warning");
    assert_eq!(warning.severity, crate::startup::WarningSeverity::Warning);
    assert!(warning.action.is_none());
}
#[test]
fn worktree_session_created_drains_queued_prompts() {
    let mut app = test_app_git();
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);
    let effects = dispatch(Action::SendPrompt("hello".into()), &mut app);
    assert!(effects.is_empty(), "no session_id yet, can't drain");
    assert_eq!(app.agents[&id].session.queue_len(), 1);
    let worktree_path = PathBuf::from("/tmp/grow-worktrees/pager-abc");
    let effects = dispatch(
        Action::TaskComplete(TaskResult::WorktreeSessionCreated {
            agent_id: id,
            session_id: event_model::SessionId::new("wt-drain-1"),
            worktree_path,
            session_cwd: PathBuf::from("/tmp/grow-worktrees/pager-abc"),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::SendPrompt { text, .. } if text == "hello"))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::FetchPromptHistory { .. }))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::RegisterActiveSession { .. }))
    );
    assert_eq!(app.agents[&id].session.queue_len(), 0);
}
#[test]
fn session_created_drains_queued_prompts() {
    let mut app = test_app();
    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    let effects = dispatch(Action::SendPrompt("queued msg".into()), &mut app);
    assert!(effects.is_empty());
    assert_eq!(app.agents[&id].session.queue_len(), 1);
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: event_model::SessionId::new("sess-drain-1"),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::SendPrompt { text, .. } if text == "queued msg"))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::FetchPromptHistory { .. }))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::RegisterActiveSession { .. }))
    );
    assert_eq!(app.agents[&id].session.queue_len(), 0);
}
#[test]
fn session_created_with_flag_emits_five_fetches_and_clears_flag() {
    use crate::views::extensions_modal::{ExtensionsModalState, ExtensionsTab};
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let a = app.agents.get_mut(&id).unwrap();
        a.session.session_id = None;
        a.session.set_pending_extensions_fetch();
        a.extensions_modal = Some(ExtensionsModalState::new(ExtensionsTab::Hooks));
    }
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: event_model::SessionId::new("s"),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert_eq!(count_extension_fetches(&effects), 3);
    assert!(effects.iter().any(
        |e| matches!(e, Effect::FetchMcpsList { session_id, .. } if session_id.0.as_ref() == "s")
    ));
    assert!(!app.agents[&id].session.pending_extensions_fetch());
}
#[test]
fn session_created_without_flag_emits_no_extension_fetches() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.session_id = None;
    assert!(!app.agents[&id].session.pending_extensions_fetch());
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: event_model::SessionId::new("s"),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert_eq!(count_extension_fetches(&effects), 0);
}
#[test]
fn session_failed_keeps_agent_clears_loading_and_toasts() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let a = app.agents.get_mut(&id).unwrap();
        a.session.session_id = Some(event_model::SessionId::new("existing"));
        a.session.set_pending_extensions_fetch();
        a.session.update_mcp_init_progress(0, 0);
    }
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionFailed {
            agent_id: id,
            error: "No space left on device".to_string(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    let agent = &app.agents[&id];
    assert!(!agent.session.pending_extensions_fetch());
    assert!(agent.session.mcp_init_progress().is_none());
    assert_eq!(
        agent.toast.as_ref().map(|(m, _)| m.as_str()),
        Some("Session creation failed: No space left on device"),
    );
}
#[test]
fn session_failed_orphan_returns_to_welcome_with_warning() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    {
        let a = app.agents.get_mut(&id).unwrap();
        a.session.session_id = None;
        a.session.forked_from = None;
        a.session.update_mcp_init_progress(0, 0);
    }
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionFailed {
            agent_id: id,
            error: "No space left on device".to_string(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(!app.agents.contains_key(&id));
    assert!(matches!(app.active_view, ActiveView::Welcome));
    assert!(
        app.startup_warnings
            .iter()
            .any(|w| { w.message == "Session creation failed: No space left on device" })
    );
}
#[test]
fn session_failed_orphan_with_fallback_toasts() {
    let mut app = test_app_with_agent();
    let keep_id = AgentId(0);
    let fail_id = AgentId(1);
    let mut session = make_test_agent_session(&app, fail_id, "unused");
    session.session_id = None;
    app.agents
        .insert(fail_id, AgentView::new(session, ScrollbackState::new()));
    app.active_view = ActiveView::Agent(fail_id);
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionFailed {
            agent_id: fail_id,
            error: "No space left on device".to_string(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(!app.agents.contains_key(&fail_id));
    assert!(matches!(app.active_view, ActiveView::Agent(id) if id == keep_id));
    assert_eq!(
        app.agents[&keep_id].toast.as_ref().map(|(m, _)| m.as_str()),
        Some("Session creation failed: No space left on device"),
    );
}
#[test]
fn session_failed_orphan_does_not_steal_other_active_agent() {
    let mut app = test_app_with_agent();
    let keep_id = AgentId(0);
    let fail_id = AgentId(1);
    let mut session = make_test_agent_session(&app, fail_id, "unused");
    session.session_id = None;
    app.agents
        .insert(fail_id, AgentView::new(session, ScrollbackState::new()));
    app.active_view = ActiveView::Agent(keep_id);
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionFailed {
            agent_id: fail_id,
            error: "No space left on device".to_string(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(!app.agents.contains_key(&fail_id));
    assert!(matches!(app.active_view, ActiveView::Agent(id) if id == keep_id));
    assert_eq!(
        app.agents[&keep_id].toast.as_ref().map(|(m, _)| m.as_str()),
        Some("Session creation failed: No space left on device"),
    );
}
#[test]
fn session_failed_orphan_on_welcome_with_survivor_uses_startup_warning() {
    let mut app = test_app_with_agent();
    let keep_id = AgentId(0);
    let fail_id = AgentId(1);
    let mut session = make_test_agent_session(&app, fail_id, "unused");
    session.session_id = None;
    app.agents
        .insert(fail_id, AgentView::new(session, ScrollbackState::new()));
    app.active_view = ActiveView::Welcome;
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionFailed {
            agent_id: fail_id,
            error: "No space left on device".to_string(),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(!app.agents.contains_key(&fail_id));
    assert!(app.agents.contains_key(&keep_id));
    assert!(matches!(app.active_view, ActiveView::Welcome));
    assert!(
        app.startup_warnings
            .iter()
            .any(|w| w.message == "Session creation failed: No space left on device"),
        "Welcome + survivor must record a startup warning; got {:?}",
        app.startup_warnings
            .iter()
            .map(|w| w.message.as_str())
            .collect::<Vec<_>>(),
    );
    assert!(
        app.agents[&keep_id].toast.is_none(),
        "must not force-switch to survivor just to toast"
    );
}
#[test]
fn switch_model_without_session_does_nothing() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    app.agents.get_mut(&id).unwrap().session.session_id = None;
    let model_id = grow_runtime::types::ModelId::new(std::sync::Arc::from("grow-4.5"));
    let effects = dispatch(
        Action::SwitchModel {
            model_id,
            effort: None,
        },
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(!app.agents[&id].session.model_switch_pending());
}
#[test]
fn new_session_seeds_mcp_init_progress() {
    let mut app = test_app();
    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    let progress = app.agents[&id].session.mcp_init_progress();
    assert!(
        progress.is_some(),
        "new session must seed mcp_init_progress",
    );
    let p = progress.unwrap();
    assert_eq!(
        p.total, 0,
        "seeded total must be 0 (unknown until shell reports)"
    );
    assert_eq!(p.connected, 0, "seeded connected must be 0");
}
#[test]
fn session_created_clears_starting_session_spinner() {
    let mut app = test_app();
    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    assert!(app.agents[&id].session.mcp_init_progress().is_some());
    dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: event_model::SessionId::new("sess-ready"),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert!(
        app.agents[&id].session.mcp_init_progress().is_none(),
        "SessionCreated must clear the 'Starting session…' spinner immediately"
    );
}
#[test]
fn new_session_without_model_switch_has_no_model_id() {
    let mut app = test_app();
    let effects = dispatch(Action::NewSession, &mut app);
    let create = effects
        .iter()
        .find(|e| matches!(e, Effect::CreateSession { .. }));
    assert!(create.is_some());
    match create.unwrap() {
        Effect::CreateSession { model_id, .. } => {
            assert!(model_id.is_none(), "plain /new must not carry a model_id",);
        }
        _ => unreachable!(),
    }
}
#[test]
fn new_session_seeds_available_commands_from_bootstrap() {
    let mut app = test_app();
    app.bootstrap_host_commands = vec![event_model::AvailableCommand::new(
        "flush".to_string(),
        "Flush memory".to_string(),
    )];
    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    assert_eq!(app.agents[&id].session.available_commands.len(), 1);
    assert_eq!(app.agents[&id].session.available_commands[0].name, "flush");
    assert_eq!(app.agents[&id].session.available_commands_generation, 1);
}
#[test]
fn new_session_empty_bootstrap_starts_at_generation_1() {
    let mut app = test_app();
    app.bootstrap_host_commands = Vec::new();
    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    assert!(app.agents[&id].session.available_commands.is_empty());
    assert_eq!(app.agents[&id].session.available_commands_generation, 1);
}
#[test]
fn worktree_session_seeds_available_commands_from_bootstrap() {
    let mut app = test_app_git();
    app.bootstrap_host_commands = vec![event_model::AvailableCommand::new(
        "plugins".to_string(),
        "List plugins".to_string(),
    )];
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);
    assert_eq!(app.agents[&id].session.available_commands.len(), 1);
    assert_eq!(
        app.agents[&id].session.available_commands[0].name,
        "plugins"
    );
    assert_eq!(app.agents[&id].session.available_commands_generation, 1);
}
#[test]
fn exit_session_unregisters_active_session() {
    let mut app = test_app_with_agent();
    let effects = dispatch(Action::ExitSession, &mut app);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::UnregisterActiveSession { .. })),
        "ExitSession must emit UnregisterActiveSession, got: {effects:?}"
    );
    assert!(matches!(app.active_view, ActiveView::Welcome));
}
#[test]
fn slash_new_dispatches_new_session() {
    let mut app = test_app_with_agent();
    let effects = dispatch(Action::SendPrompt("/new".into()), &mut app);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. }))
    );
}
#[test]
fn new_session_falls_back_to_app_cwd_on_welcome_screen() {
    let mut app = test_app();
    assert!(matches!(app.active_view, ActiveView::Welcome));
    let effects = dispatch(Action::NewSession, &mut app);
    let create = effects
        .iter()
        .find(|e| matches!(e, Effect::CreateSession { .. }));
    assert!(create.is_some(), "expected CreateSession effect");
    match create.unwrap() {
        Effect::CreateSession { cwd, .. } => assert_eq!(cwd, &PathBuf::from("/tmp")),
        _ => unreachable!(),
    }
    let new_id = AgentId(0);
    assert!(!app.agents[&new_id].session.is_worktree);
}
#[test]
fn new_session_starts_with_prompt_focused() {
    let mut app = test_app();
    assert!(matches!(app.active_view, ActiveView::Welcome));
    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    assert_eq!(app.agents[&id].active_pane, ActivePane::Prompt);
}
#[test]
fn switch_model_deferred_when_no_session_id() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let model_id = grow_runtime::types::ModelId::new(std::sync::Arc::from("grow-4.5"));
    app.agents.get_mut(&id).unwrap().session.session_id = None;
    let effects = dispatch(
        Action::SwitchModel {
            model_id: model_id.clone(),
            effort: None,
        },
        &mut app,
    );
    assert!(effects.is_empty());
    assert_eq!(
        app.agents[&id].session.deferred_model_switch,
        Some((model_id, None))
    );
    assert!(!app.agents[&id].session.model_switch_pending());
}

#[test]
fn pre_session_model_switch_updates_display_projection_toast_and_project_picker_create() {
    use crate::views::question_view::QuestionSelection;

    let mut app = project_picker_app();
    let default_id = grow_runtime::types::ModelId::new("deepseek/deepseek-flash");
    let grok_id = grow_runtime::types::ModelId::new("magpie/grok-4.7-fast");
    let mut grok_info = grow_runtime::types::ModelInfo::new(grok_id.clone(), "Grok 4.7 Fast");
    grok_info.context_window = Some(500_000);
    grok_info.reasoning_efforts = vec![
        grow_runtime::types::ReasoningEffortOption::from_effort(grow_runtime::ReasoningEffort::Low),
        grow_runtime::types::ReasoningEffortOption::from_effort(grow_runtime::ReasoningEffort::High),
    ];
    app.models.available.insert(
        default_id.clone(),
        grow_runtime::types::ModelInfo::new(default_id.clone(), "deepseek-flash"),
    );
    app.models.available.insert(grok_id.clone(), grok_info);
    app.models.current = Some(default_id);

    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    assert!(app.agents[&id].session.session_id.is_none());
    assert!(app.agents[&id].pending_project_create.is_some());

    let effects = dispatch(
        Action::SwitchModel {
            model_id: grok_id.clone(),
            effort: Some(grow_runtime::ReasoningEffort::High),
        },
        &mut app,
    );
    assert!(effects.is_empty());

    let agent = &app.agents[&id];
    let display = agent.session.models_for_display();
    assert_eq!(
        display.prompt_label(true).as_deref(),
        Some("magpie/grok-4.7-fast (high)")
    );
    assert_eq!(display.get_context_window(), Some(500_000));
    assert!(
        agent
            .toast
            .as_ref()
            .is_some_and(|(t, _)| t.as_str().contains("magpie/grok-4.7-fast (high)")
                && t.as_str().contains("project")),
        "expected visible pre-session toast, got {:?}",
        agent.toast.as_ref().map(|(t, _)| t.as_str())
    );

    // Reopening Pick model must mark the deferred selection as `(current)`.
    app.agents
        .get_mut(&id)
        .unwrap()
        .open_command_picker("model", "");
    let Some(crate::views::modal::ActiveModal::ArgPicker { items, .. }) =
        app.agents[&id].active_modal.as_ref()
    else {
        panic!("expected Pick model ArgPicker");
    };
    assert!(
        items
            .iter()
            .any(|item| item.display == "magpie/grok-4.7-fast (current)"),
        "Pick model must mark deferred pre-session choice as (current), got {items:?}"
    );
    app.agents.get_mut(&id).unwrap().active_modal = None;

    // Confirming project picker carries `magpie/grok-4.7-fast` straight into CreateSession
    // and retains explicit effort in `deferred_model_switch` for post-create application.
    let agent_mut = app.agents.get_mut(&id).unwrap();
    agent_mut
        .question_view
        .as_mut()
        .expect("project picker")
        .selections[0] = QuestionSelection::Single(Some(0));
    let crate::app::root::InputOutcome::Action(action) = agent_mut.submit_question_answers_for_test(false) else {
        panic!("expected ProjectSelected action");
    };
    let create_effects = dispatch(action, &mut app);
    assert!(
        create_effects.iter().any(|e| matches!(
            e,
            Effect::CreateSession {
                model_id: Some(m),
                ..
            } if m == &grok_id
        )),
        "CreateSession must carry the pre-session chosen model, got {create_effects:?}"
    );
    assert_eq!(
        app.agents[&id].session.deferred_model_switch,
        Some((grok_id, Some(grow_runtime::ReasoningEffort::High)))
    );
}

#[test]
fn mid_turn_model_switch_shows_queued_toast_without_mutating_committed_model() {
    crate::appearance::cache::set_show_model_provider(false);
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let sid = app.agents[&id].session.session_id.clone().unwrap();
    let current_id = grow_runtime::types::ModelId::new("deepseek/deepseek-flash");
    let grok_id = grow_runtime::types::ModelId::new("magpie/grok-4.7-fast");
    let agent = app.agents.get_mut(&id).unwrap();
    agent.session.models.available.insert(
        current_id.clone(),
        grow_runtime::types::ModelInfo::new(current_id.clone(), "deepseek-flash"),
    );
    agent.session.models.available.insert(
        grok_id.clone(),
        grow_runtime::types::ModelInfo::new(grok_id.clone(), "Grok 4.7 Fast"),
    );
    agent.session.models.current = Some(current_id.clone());
    agent.session.models.reasoning_effort = Some(grow_runtime::ReasoningEffort::Medium);
    agent.session.state = crate::app::session::AgentState::TurnRunning;

    // 1. Effort-only switch mid-turn shows `<model> (<from> → <to>)` and live_status.
    let effort_effects = dispatch(
        Action::PatchEffort {
            model_id: current_id.clone(),
            effort: grow_runtime::ReasoningEffort::High,
        },
        &mut app,
    );
    assert_eq!(effort_effects.len(), 1);
    {
        let agent = &app.agents[&id];
        assert_eq!(
            agent.session.prompt_model_label(false).as_deref(),
            Some("deepseek-flash (medium → high)")
        );
        assert_eq!(
            agent.session.live_status(120).as_deref(),
            Some("model → deepseek-flash (high) (next step)")
        );
        assert!(agent.session.control_feedback_active());
    }

    // 2. Model switch mid-turn preserves committed model while rendering `old → new`
    // persistently in footer + turn_status and updating toast copy.
    let effects = dispatch(
        Action::SwitchModel {
            model_id: grok_id.clone(),
            effort: Some(grow_runtime::ReasoningEffort::High),
        },
        &mut app,
    );
    assert_eq!(effects.len(), 1);
    {
        let agent = &app.agents[&id];
        assert_eq!(
            agent.session.models.current,
            Some(current_id),
            "committed model must remain unchanged until authoritative ModelChanged"
        );
        assert_eq!(
            agent.session.prompt_model_label(false).as_deref(),
            Some("deepseek-flash (medium) → Grok 4.7 Fast (high)")
        );
        assert_eq!(
            agent.session.prompt_model_label(true).as_deref(),
            Some("deepseek/deepseek-flash (medium) → magpie/grok-4.7-fast (high)")
        );
        assert_eq!(
            agent.session.live_status(120).as_deref(),
            Some("model → Grok 4.7 Fast (high) (next step)")
        );
        assert!(
            agent
                .toast
                .as_ref()
                .is_some_and(|(t, _)| t.as_str().contains("switching at next step")
                    && t.as_str().contains("magpie/grok-4.7-fast (high)")),
            "expected next-step switch toast during running turn, got {:?}",
            agent.toast.as_ref().map(|(t, _)| t.as_str())
        );
    }

    // 3. Authoritative ModelChanged arriving mid-turn settles footer, clears
    // live_status, and displays a confirmation toast.
    crate::app::runtime_handler::handle_runtime_event(
        grow_runtime::RuntimeEventEnvelope::session(
            sid.0.to_string(),
            grow_runtime::RuntimeEvent::ModelChanged {
                session_id: sid.0.to_string(),
                model_id: grok_id.0.to_string(),
                effort: Some(grow_runtime::ReasoningEffort::High),
            },
        ),
        &mut app,
    );
    let agent = &app.agents[&id];
    assert_eq!(agent.session.models.current, Some(grok_id));
    assert_eq!(
        agent.session.prompt_model_label(false).as_deref(),
        Some("Grok 4.7 Fast (high)")
    );
    assert_eq!(agent.session.live_status(120), None);
    assert!(
        agent
            .toast
            .as_ref()
            .is_some_and(|(t, _)| t.as_str().contains("Model switched")
                && t.as_str().contains("Grok 4.7 Fast (high)")),
        "expected switched confirmation toast, got {:?}",
        agent.toast.as_ref().map(|(t, _)| t.as_str())
    );
}
#[test]
fn deferred_model_switch_applied_on_session_created() {
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let model_id = grow_runtime::types::ModelId::new(std::sync::Arc::from("grow-4.5"));
    let session_id: event_model::SessionId = "new-session".into();
    app.agents.get_mut(&id).unwrap().session.session_id = None;
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .deferred_model_switch = Some((model_id.clone(), None));
    let effects = dispatch(
        Action::TaskComplete(TaskResult::SessionCreated {
            agent_id: id,
            session_id: session_id.clone(),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.deferred_model_switch.is_none());
    assert!(app.agents[&id].session.model_switch_pending());
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::SwitchModel {
            agent_id: a_id,
            session_id: s_id,
            model_id: m_id,
            .. } if *a_id == id && *s_id == session_id && *m_id == model_id
    )));
}
#[test]
fn deferred_model_switch_applied_on_worktree_session_created() {
    let mut app = test_app_git();
    let model_id = grow_runtime::types::ModelId::new(std::sync::Arc::from("grow-4.5"));
    dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    let id = AgentId(0);
    app.agents
        .get_mut(&id)
        .unwrap()
        .session
        .deferred_model_switch = Some((model_id.clone(), None));
    let session_id: event_model::SessionId = "wt-session".into();
    let effects = dispatch(
        Action::TaskComplete(TaskResult::WorktreeSessionCreated {
            agent_id: id,
            session_id: session_id.clone(),
            worktree_path: PathBuf::from("/tmp/worktree"),
            session_cwd: PathBuf::from("/tmp/worktree"),
            models: None,
            behavior: None,
            snapshot: None,
        }),
        &mut app,
    );
    assert!(app.agents[&id].session.deferred_model_switch.is_none());
    assert!(app.agents[&id].session.model_switch_pending());
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::SwitchModel {
            agent_id: a_id,
            session_id: s_id,
            model_id: m_id,
            .. } if *a_id == id && *s_id == session_id && *m_id == model_id
    )));
}
/// Session startup is blocked only by the workspace trust gate.
#[test]
fn session_startup_allowed_requires_trust() {
    let mut app = test_app();
    assert!(app.session_startup_allowed());
    app.trust_state = TrustState::pending_for_test(PathBuf::from("/x"));
    assert!(
        !app.session_startup_allowed(),
        "pending trust must block session startup",
    );
}
/// Accepting the trust question (its `finish_trust` tail) resolves trust and
/// replays the deferred startup. (Declining quits
/// instead -- see `welcome_trust_decline_keys_quit` in `app::root`.)
#[test]
fn finish_trust_resolves_and_replays_startup() {
    let mut app = test_app();
    app.trust_state = TrustState::pending_for_test(PathBuf::from("/x"));
    app.deferred_startup.session =
        Some(crate::app::session_startup::DeferredSessionStartup::Load {
            session_id: "deferred-session".into(),
            session_cwd: None,
        });
    let effects = finish_trust(&mut app);
    assert!(matches!(app.trust_state, TrustState::Done));
    assert!(
        app.deferred_startup.session.is_none(),
        "resolving trust must drain the deferred startup",
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::LoadSession { .. })),
        "deferred load must replay once trust resolves",
    );
}
/// Accepting the trust question persists the grant to the store and resolves
/// trust. GROW_HOME-isolated so the write hits a temp store, not the real one.
#[serial_test::serial(GROW_HOME)]
#[test]
fn trust_folder_grants_and_resolves() {
    if crate::test_util::run_with_isolated_grow_home(concat!(
        module_path!(),
        "::trust_folder_grants_and_resolves"
    )) {
        return;
    }
    use grow_runtime::trust::{TrustStore, workspace_key};
    simulate_release_build();
    let repo = tempfile::tempdir().expect("repo tempdir");
    let workspace = workspace_key(repo.path());
    let mut app = test_app();
    app.cwd = repo.path().to_path_buf();
    app.trust_state = TrustState::Pending {
        workspace: workspace.clone(),
        expected_identity: grow_runtime::trust::workspace_identity_for_cwd(repo.path(), &workspace)
            .unwrap(),
    };
    let _ = dispatch(Action::TrustFolder, &mut app);
    assert!(matches!(app.trust_state, TrustState::Done));
    assert!(
        TrustStore::load().is_trusted(&workspace),
        "accepting must persist the trust grant for the workspace",
    );
}

/// A trust answer applies to the entity shown before the wait, not whatever
/// later appears at the same pathname.
#[serial_test::serial(GROW_HOME)]
#[test]
fn trust_folder_rejects_confirmation_period_replacement() {
    if crate::test_util::run_with_isolated_grow_home(concat!(
        module_path!(),
        "::trust_folder_rejects_confirmation_period_replacement"
    )) {
        return;
    }
    use grow_runtime::trust::{TrustStore, workspace_identity_for_cwd, workspace_key};
    simulate_release_build();

    let root = tempfile::tempdir().expect("repo parent tempdir");
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    gix::init(&repo).unwrap();
    let workspace = workspace_key(&repo);
    let expected_identity = workspace_identity_for_cwd(&repo, &workspace).unwrap();

    let mut app = test_app();
    app.cwd = repo.clone();
    app.trust_state = TrustState::Pending {
        workspace: workspace.clone(),
        expected_identity,
    };

    std::fs::rename(&repo, root.path().join("old-repo")).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    gix::init(&repo).unwrap();

    let effects = dispatch(Action::TrustFolder, &mut app);
    assert!(effects.is_empty());
    assert!(matches!(app.trust_state, TrustState::Pending { .. }));
    assert!(
        !TrustStore::load().is_trusted_for_cwd(&repo, &workspace),
        "accepting the stale question must not trust the replacement",
    );
}
/// Regression / negative-space: a session-creating dispatch (e.g. the
/// global `Ctrl+N` `NewSession`, which bypasses the welcome interceptor) must
/// NOT create a session while `TrustState::Pending` -- the dispatch
/// chokepoint stashes it, and it replays exactly once when trust resolves.
#[test]
fn new_session_is_gated_while_trust_pending() {
    let mut app = test_app();
    app.trust_state = TrustState::pending_for_test(PathBuf::from("/x"));
    assert!(app.agents.is_empty());
    let effects = dispatch(Action::NewSession, &mut app);
    assert!(
        app.agents.is_empty(),
        "no session may be created while trust is Pending",
    );
    assert!(
        app.deferred_startup.new_session,
        "the new-session intent must be stashed for replay",
    );
    assert!(effects.is_empty(), "a gated NewSession produces no effects");
    let _ = finish_trust(&mut app);
    assert!(matches!(app.trust_state, TrustState::Done));
    assert!(
        !app.deferred_startup.new_session,
        "the stashed new-session intent is consumed on replay",
    );
    assert_eq!(
        app.agents.len(),
        1,
        "the deferred new session replays exactly once after trust resolves",
    );
}
/// Atomicity: when several startup intents coexist (e.g. CLI
/// `--resume` + an incidental `Ctrl+N` deferred during the trust question),
/// `drain_startup_actions` replays the highest-priority one and leaves NO
/// `startup_*` field set — no stale intent can fire on a later drain.
#[test]
fn drain_clears_all_startup_fields_even_when_intents_coexist() {
    let mut app = test_app();
    app.deferred_startup.session =
        Some(crate::app::session_startup::DeferredSessionStartup::Load {
            session_id: "deferred-session".into(),
            session_cwd: None,
        });
    app.deferred_startup.new_session = true;
    app.deferred_startup.worktree_label = Some("stray".into());
    let effects = drain_startup_actions(&mut app);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::LoadSession { .. })),
        "the higher-priority deferred resume replays",
    );
    assert!(app.deferred_startup.session.is_none());
    assert!(app.deferred_startup.session.is_none());
    assert!(!app.deferred_startup.worktree);
    assert!(app.deferred_startup.worktree_label.is_none());
    assert!(
        !app.deferred_startup.new_session,
        "the superseded Ctrl+N intent must be cleared, not left set",
    );
    assert!(app.deferred_startup.prompt.is_none());
    assert!(!app.deferred_startup.open_dashboard);
}
/// The `--worktree <ref>` feature must keep
/// working through the startup gate. A `NewWorktreeSession` carrying a
/// `git_ref` dispatched while the trust gate is closed is stashed into
/// `deferred_startup.worktree_ref` by the chokepoint; once the gate opens the drain
/// replays it as the worktree's git ref and clears the field.
#[test]
fn deferred_worktree_ref_replays_through_gate() {
    let mut app = test_app();
    app.cwd_has_git_ancestor = true;
    app.trust_state = TrustState::pending_for_test(PathBuf::from("/x"));
    let effects = dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: Some("wt".into()),
            git_ref: Some("feature-branch".into()),
        },
        &mut app,
    );
    assert!(
        effects.is_empty(),
        "a gated worktree session produces no effects",
    );
    assert_eq!(
        app.deferred_startup.worktree_ref.as_deref(),
        Some("feature-branch"),
        "the --worktree <ref> must be stashed for replay",
    );
    assert!(app.deferred_startup.worktree);
    let effects = finish_trust(&mut app);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::CreateWorktreeSession {
                git_ref: Some(r),
                .. } if r == "feature-branch"
        )),
        "the deferred --worktree <ref> replays with its git ref",
    );
    assert!(
        app.deferred_startup.worktree_ref.is_none(),
        "the stashed worktree ref is consumed by the drain",
    );
    assert!(!app.deferred_startup.worktree);
}
/// Regression: a gated worktree-WITHOUT-load-id must
/// not clobber a `--resume`/`LoadSession` id a previous gated action already
/// stashed. Otherwise `drain_startup_actions` loses the resume intent and
/// opens a blank worktree instead of a worktree-with-resume.
#[test]
fn gated_worktree_without_load_id_preserves_stashed_resume() {
    let mut app = test_app();
    app.cwd_has_git_ancestor = true;
    app.trust_state = TrustState::pending_for_test(PathBuf::from("/x"));
    let effects = dispatch(Action::LoadSession("resume-me".into(), None), &mut app);
    assert!(effects.is_empty(), "a gated resume produces no effects");
    assert_eq!(
        app.deferred_startup.session.as_ref().and_then(|d| match d {
            crate::app::session_startup::DeferredSessionStartup::Load { session_id, .. } =>
                Some(session_id.as_str()),
            _ => None,
        }),
        Some("resume-me"),
        "the gated resume id must be stashed",
    );
    let effects = dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    assert!(effects.is_empty(), "a gated worktree produces no effects");
    assert_eq!(
        app.deferred_startup.session.as_ref().and_then(|d| match d {
            crate::app::session_startup::DeferredSessionStartup::Load { session_id, .. } =>
                Some(session_id.as_str()),
            _ => None,
        }),
        Some("resume-me"),
        "the worktree-without-load-id must preserve the stashed resume id",
    );
    assert!(
        app.deferred_startup.worktree,
        "the worktree intent is stashed too"
    );
    let effects = finish_trust(&mut app);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::CreateWorktreeSession {
                load_session_id: Some(id),
                .. } if id == "resume-me"
        )),
        "the deferred worktree replays with the preserved resume id",
    );
    assert!(app.deferred_startup.session.is_none());
    assert!(!app.deferred_startup.worktree);
}
/// Regression (derisk pass): the same clobber class as the resume-id fix,
/// now for the worktree companion fields. A gated worktree dispatch carrying
/// `None` label/ref must NOT erase a `--worktree <label>` / `--worktree-ref
/// <ref>` a previous gated action already stashed -- otherwise the drain
/// drops the label and builds off the default branch instead of the ref.
#[test]
fn gated_worktree_with_none_companions_preserves_stashed_label_and_ref() {
    let mut app = test_app();
    app.cwd_has_git_ancestor = true;
    app.trust_state = TrustState::pending_for_test(PathBuf::from("/x"));
    let effects = dispatch(
        Action::NewWorktreeSession {
            load_session_id: Some("mysess".into()),
            label: Some("mylabel".into()),
            git_ref: Some("featbranch".into()),
        },
        &mut app,
    );
    assert!(effects.is_empty(), "a gated worktree produces no effects");
    assert!(matches!(
        app.deferred_startup.session.as_ref(),
        Some(crate::app::session_startup::DeferredSessionStartup::Load { session_id, .. }) if session_id == "mysess"
    ));
    assert_eq!(
        app.deferred_startup.worktree_label.as_deref(),
        Some("mylabel")
    );
    assert_eq!(
        app.deferred_startup.worktree_ref.as_deref(),
        Some("featbranch")
    );
    let effects = dispatch(
        Action::NewWorktreeSession {
            load_session_id: None,
            label: None,
            git_ref: None,
        },
        &mut app,
    );
    assert!(effects.is_empty(), "a gated worktree produces no effects");
    assert_eq!(
        app.deferred_startup.session.as_ref().and_then(|d| match d {
            crate::app::session_startup::DeferredSessionStartup::Load { session_id, .. } =>
                Some(session_id.as_str()),
            _ => None,
        }),
        Some("mysess"),
        "the blank worktree must preserve the stashed resume id",
    );
    assert_eq!(
        app.deferred_startup.worktree_label.as_deref(),
        Some("mylabel"),
        "the blank worktree must preserve the stashed label",
    );
    assert_eq!(
        app.deferred_startup.worktree_ref.as_deref(),
        Some("featbranch"),
        "the blank worktree must preserve the stashed git ref",
    );
    assert!(app.deferred_startup.worktree);
    let effects = finish_trust(&mut app);
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::CreateWorktreeSession {
                load_session_id: Some(id),
                label: Some(l),
                git_ref: Some(r),
                .. } if id == "mysess" && l == "mylabel" && r == "featbranch"
        )),
        "the deferred worktree replays with the preserved id, label, and ref",
    );
    assert!(app.deferred_startup.worktree_ref.is_none());
    assert!(app.deferred_startup.worktree_label.is_none());
    assert!(app.deferred_startup.session.is_none());
    assert!(!app.deferred_startup.worktree);
}
#[test]
fn dispatch_new_session_answered_with_persist_never_updates_mode_and_emits_effect() {
    let mut app = new_session_test_app();
    app.new_session_worktree_mode = crate::app::root::WorktreeMode::Ask;
    let effects = dispatch(
        Action::NewSessionAnswered {
            worktree: false,
            persist_mode: Some(crate::app::root::WorktreeMode::Never),
        },
        &mut app,
    );
    assert_eq!(
        app.new_session_worktree_mode,
        crate::app::root::WorktreeMode::Never
    );
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::PersistWorktreeMode {
                config_key: "new_session_worktree_mode",
                ..
            }
        )),
        "expected PersistWorktreeMode with config_key new_session_worktree_mode"
    );
}
#[test]
fn dispatch_new_session_has_empty_scrollback() {
    let mut app = test_app_with_agent();
    dispatch(Action::NewSession, &mut app);
    let new_id = AgentId(1);
    assert_eq!(app.agents[&new_id].scrollback.len(), 0);
}
#[test]
fn translate_local_submit_always_returns_persist_always_for_new_session() {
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
    .with_local_kind(LocalQuestionKind::NewSession);
    state.selections[0] = crate::views::question_view::QuestionSelection::Single(Some(2));
    let kind = state.local_kind.take().unwrap();
    let outcome = crate::app::agent_view::translate_local_submit_for_test(&state, kind, false);
    match outcome {
        crate::app::root::InputOutcome::Action(Action::NewSessionAnswered {
            worktree,
            persist_mode,
        }) => {
            assert!(worktree);
            assert_eq!(persist_mode, Some(crate::app::root::WorktreeMode::Always));
        }
        other => panic!("expected NewSessionAnswered with persist Always, got {other:?}"),
    }
}
#[test]
fn translate_local_submit_never_returns_persist_never_for_new_session() {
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
    .with_local_kind(LocalQuestionKind::NewSession);
    state.selections[0] = crate::views::question_view::QuestionSelection::Single(Some(3));
    let kind = state.local_kind.take().unwrap();
    let outcome = crate::app::agent_view::translate_local_submit_for_test(&state, kind, false);
    match outcome {
        crate::app::root::InputOutcome::Action(Action::NewSessionAnswered {
            worktree,
            persist_mode,
        }) => {
            assert!(!worktree);
            assert_eq!(persist_mode, Some(crate::app::root::WorktreeMode::Never));
        }
        other => panic!("expected NewSessionAnswered with persist Never, got {other:?}"),
    }
}
#[test]
fn delete_session_action_emits_delete_effect() {
    use crate::app::actions::AfterSessionDelete;
    let mut app = test_app_with_agent();
    open_session_picker_with(&mut app, vec![make_picker_entry("s1", "/repo")]);
    let effects = dispatch(
        Action::DeleteSession {
            session_id: "s1".into(),
            cwd: "/repo".into(),
        },
        &mut app,
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::DeleteSession {
            session_id,
            cwd,
            after: AfterSessionDelete::Stay, ..
        }] if session_id == "s1" && cwd == "/repo"
    ));
}
#[test]
fn delete_current_session_confirm_emits_effect() {
    use crate::app::actions::AfterSessionDelete;
    let mut app = test_app_with_agent();
    {
        let a = app.agents.get_mut(&AgentId(0)).unwrap();
        a.session.session_id = Some(event_model::SessionId::new("sess-current"));
        a.session.cwd = std::path::PathBuf::from("/repo");
    }
    assert!(dispatch(Action::DeleteCurrentSession, &mut app).is_empty());
    assert!(app.session_deletion.is_some());
    dispatch(Action::CancelSessionDelete, &mut app);
    assert!(dispatch(Action::ConfirmSessionDelete, &mut app).is_empty());
    dispatch(Action::DeleteCurrentSession, &mut app);
    let effects = dispatch(Action::ConfirmSessionDelete, &mut app);
    assert_eq!(
        effects.len(),
        1,
        "backend preflight owns cancellation: {effects:?}"
    );
    assert!(!effects.iter().any(|effect| matches!(
        effect,
        Effect::CancelTurn { .. } | Effect::KillBgTask { .. }
    )));
    assert!(
        matches!(
            effects.last(),
            Some(Effect::DeleteSession {
                session_id,
                after: AfterSessionDelete::Stay,
                ..
            }) if session_id == "sess-current"
        ),
        "got {effects:?}"
    );
}
#[test]
fn delete_current_session_complete_welcome_and_guard() {
    use crate::app::actions::{AfterSessionDelete, TaskResult};
    let mut app = test_app_with_agent();
    app.agents.get_mut(&AgentId(0)).unwrap().session.session_id =
        Some(event_model::SessionId::new("sess-a"));
    let effects = dispatch_task_result(
        TaskResult::DeleteSessionComplete {
            bindings: session_delete_bindings(&app, &("sess-a")),
            session_id: "sess-a".into(),
            after: AfterSessionDelete::Welcome,
        },
        &mut app,
    );
    assert!(matches!(app.active_view, ActiveView::Welcome));
    assert!(app.agents.is_empty());
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::UnregisterActiveSession { .. }))
    );
    let mut app = test_app_with_agent();
    app.agents.get_mut(&AgentId(0)).unwrap().session.session_id =
        Some(event_model::SessionId::new("sess-a"));
    let other = AgentId(1);
    let session = make_test_agent_session(&app, other, "unused");
    app.agents
        .insert(other, AgentView::new(session, ScrollbackState::new()));
    app.agents.get_mut(&other).unwrap().session.session_id = Some(event_model::SessionId::new("sess-b"));
    app.active_view = ActiveView::Agent(other);
    let effects = dispatch_task_result(
        TaskResult::DeleteSessionComplete {
            bindings: session_delete_bindings(&app, &("sess-a")),
            session_id: "sess-a".into(),
            after: AfterSessionDelete::Welcome,
        },
        &mut app,
    );
    assert!(matches!(app.active_view, ActiveView::Agent(id) if id == other));
    assert!(!app.agents.contains_key(&AgentId(0)));
    assert!(!effects.iter().any(|e| matches!(e, Effect::Quit)));
}
#[test]
fn entry_title_falls_back_to_short_session_id_when_no_prompt() {
    use crate::views::session_title::entry_title;
    let mut app = test_app_with_agent();
    if let Some(a) = app.agents.get_mut(&AgentId(0)) {
        a.session.session_id = Some("abcdef0123456".into());
    }
    let title = entry_title(&app.agents[&AgentId(0)]);
    assert_eq!(title, "session abcdef01");
}
#[test]
fn new_session_opens_project_picker_before_creating_session_for_non_project_dir() {
    let mut app = project_picker_app();
    let effects = dispatch(Action::NewSession, &mut app);
    let agent = app.agents.get(&AgentId(0)).expect("placeholder agent");
    assert!(matches!(
        agent
            .question_view
            .as_ref()
            .and_then(|q| q.local_kind.as_ref()),
        Some(crate::views::question_view::LocalQuestionKind::ProjectSelect { .. })
    ));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. })),
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::FetchProjectPickerRecents { .. }))
    );
}

#[test]
fn project_picker_recents_complete_only_for_untouched_picker() {
    let mut app = project_picker_app();
    let effects = dispatch(Action::NewSession, &mut app);
    let (agent_id, picker_id) = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::FetchProjectPickerRecents {
                agent_id,
                picker_id,
            } => Some((*agent_id, picker_id.clone())),
            _ => None,
        })
        .expect("picker must schedule async recent-dir loading");
    assert_eq!(
        app.agents[&agent_id]
            .question_view
            .as_ref()
            .unwrap()
            .questions[0]
            .options
            .len(),
        2
    );
    let recent = PathBuf::from("/projects/recent");
    report_mcp_progress(&mut app, 1);
    dispatch(
        Action::TaskComplete(TaskResult::ProjectPickerRecentsLoaded {
            agent_id,
            picker_id,
            dirs: vec![(recent.clone(), chrono::Utc::now())],
        }),
        &mut app,
    );
    let agent = &app.agents[&agent_id];
    let Some(crate::views::question_view::LocalQuestionKind::ProjectSelect {
        resolved_paths, ..
    }) = agent
        .question_view
        .as_ref()
        .and_then(|question| question.local_kind.as_ref())
    else {
        panic!("project picker must remain open");
    };
    assert_eq!(resolved_paths.last(), Some(&recent));

    let mut interacted = project_picker_app();
    let effects = dispatch(Action::NewSession, &mut interacted);
    let (agent_id, picker_id) = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::FetchProjectPickerRecents {
                agent_id,
                picker_id,
            } => Some((*agent_id, picker_id.clone())),
            _ => None,
        })
        .unwrap();
    interacted.agents[&agent_id]
        .question_view
        .as_mut()
        .unwrap()
        .set_cursor(1);
    dispatch(
        Action::TaskComplete(TaskResult::ProjectPickerRecentsLoaded {
            agent_id,
            picker_id,
            dirs: vec![(PathBuf::from("/projects/stale"), chrono::Utc::now())],
        }),
        &mut interacted,
    );
    assert_eq!(
        interacted.agents[&agent_id]
            .question_view
            .as_ref()
            .unwrap()
            .questions[0]
            .options
            .len(),
        2,
        "user navigation makes the async completion stale"
    );
}

#[test]
fn closed_project_picker_recents_completion_is_a_noop() {
    let mut app = project_picker_app();
    let effects = dispatch(Action::NewSession, &mut app);
    let (agent_id, picker_id) = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::FetchProjectPickerRecents {
                agent_id,
                picker_id,
            } => Some((*agent_id, picker_id.clone())),
            _ => None,
        })
        .expect("picker must schedule async recent-dir loading");
    let outcome = {
        let agent = app.agents.get_mut(&agent_id).unwrap();
        agent.question_view.as_mut().unwrap().selections[0] =
            crate::views::question_view::QuestionSelection::Single(Some(0));
        agent.submit_question_answers_for_test(false)
    };
    let crate::app::root::InputOutcome::Action(action) = outcome else {
        panic!("project picker selection must produce an action");
    };
    let selection_effects = dispatch(action, &mut app);
    assert_eq!(
        selection_effects
            .iter()
            .filter(|effect| matches!(effect, Effect::CreateSession { .. }))
            .count(),
        1
    );
    let cwd = app.cwd.clone();
    let session_cwd = app.agents[&agent_id].session.cwd.clone();
    dispatch(
        Action::TaskComplete(TaskResult::ProjectPickerRecentsLoaded {
            agent_id,
            picker_id,
            dirs: vec![(PathBuf::from("/stale"), chrono::Utc::now())],
        }),
        &mut app,
    );
    let agent = &app.agents[&agent_id];
    assert!(agent.pending_project_create.is_none());
    assert!(agent.question_view.is_none());
    assert_eq!(app.cwd, cwd);
    assert_eq!(agent.session.cwd, session_cwd);
}

#[test]
fn initial_prompt_is_attached_to_the_already_open_project_picker() {
    let mut app = project_picker_app();
    dispatch(Action::NewSession, &mut app);
    report_mcp_progress(&mut app, 1);

    let effects = dispatch(Action::SendPrompt("hello".into()), &mut app);

    let agent = app.agents.get(&AgentId(0)).expect("placeholder agent");
    let Some(crate::views::question_view::LocalQuestionKind::ProjectSelect {
        stashed_prompt, ..
    }) = agent
        .question_view
        .as_ref()
        .and_then(|q| q.local_kind.as_ref())
    else {
        panic!("project picker must remain open");
    };
    assert_eq!(stashed_prompt, "hello");
    assert!(effects.is_empty());
}

fn report_mcp_progress(app: &mut AppView, connected: usize) {
    use grow_runtime::{RuntimeEvent, RuntimeEventEnvelope};

    let event = RuntimeEvent::McpInitProgress {
        connected,
        ready: connected,
        total: 2,
    };
    crate::app::runtime_handler::handle_runtime_event(RuntimeEventEnvelope::global(event), app);
}

#[test]
fn project_picker_accepts_input_once_while_mcp_servers_connect() {
    use crate::app::root::dispatch::session::lifecycle::skip_picker_and_create_session;

    for skip in [false, true] {
        let mut app = project_picker_app();
        dispatch(Action::NewSession, &mut app);
        let id = AgentId(0);
        report_mcp_progress(&mut app, 1);
        let agent = app.agents.get_mut(&id).unwrap();
        agent.question_view.as_mut().unwrap().selections[0] =
            crate::views::question_view::QuestionSelection::Single(Some(0));
        let crate::app::root::InputOutcome::Action(action) =
            agent.submit_question_answers_for_test(skip)
        else {
            panic!("expected a project selection");
        };
        let effects = dispatch(action, &mut app);
        assert_eq!(
            effects
                .iter()
                .filter(|e| matches!(e, Effect::CreateSession { .. }))
                .count(),
            1
        );
        assert!(app.agents[&id].pending_project_create.is_none());
        dispatch(Action::SendPrompt("hello".into()), &mut app);
        assert_eq!(app.agents[&id].session.queue_len(), 1);

        report_mcp_progress(&mut app, 2);
        assert!(skip_picker_and_create_session(&mut app, id).is_empty());
        let effects = dispatch(
            Action::TaskComplete(TaskResult::SessionCreated {
                agent_id: id,
                session_id: event_model::SessionId::new("picker-ready"),
                models: None,
                behavior: None,
                snapshot: None,
            }),
            &mut app,
        );
        assert_eq!(
            effects
                .iter()
                .filter(|e| matches!(e, Effect::SendPrompt { .. }))
                .count(),
            1
        );
    }
}

#[test]
fn welcome_draft_after_dashboard_directory_choice_starts_one_session() {
    let mut app = project_picker_app();
    crate::app::root::dispatch::dispatch_before_forward(Action::NewSession, &mut app);
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join(".git")).unwrap();
    app.cwd = project.path().to_owned();
    let effects = dispatch(Action::SendPrompt("first".into()), &mut app);
    assert!(matches!(&effects[..], [Effect::CreateSession { cwd, .. }] if cwd == &app.cwd));
    assert_eq!(app.agents[&AgentId(0)].session.queue_len(), 1);
    let second = dispatch(Action::SendPrompt("next".into()), &mut app);
    assert!(!second.iter().any(|e| matches!(e, Effect::CreateSession { .. })));
}

#[test]
fn welcome_typing_and_paste_stay_in_composer_until_submission() {
    check_welcome_paste(
        crate::clipboard::ClipboardProbeHook::no_raster(Some("ello")),
        false,
    );
}

#[test]
fn welcome_submission_waits_for_paste_probe() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    let mut app = project_picker_app();
    let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    let first = key(KeyCode::Char('h'));
    let InputOutcome::ActionThenForward(action) = app.handle_input(&first) else {
        panic!("expected welcome input");
    };
    let effects = crate::app::root::dispatch::dispatch_before_forward(action, &mut app);
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. }))
    );
    for event in [first, key(KeyCode::Char('2')), key(KeyCode::Backspace)] {
        app.handle_input(&event);
    }
    crate::clipboard::set_clipboard_probe_hook(crate::clipboard::ClipboardProbeHook {
        text: Some("ello".into()),
        ..crate::clipboard::ClipboardProbeHook::snapshot_unavailable()
    });
    app.handle_input(&Event::Key(KeyEvent::new(
        KeyCode::Char('v'),
        KeyModifiers::CONTROL,
    )));
    crate::clipboard::clear_clipboard_probe_hook();
    let agent = &app.agents[&AgentId(0)];
    assert_eq!(agent.prompt.text(), "h");
    assert!(agent.question_view.is_none());
    assert_eq!(agent.paste_probe_in_flight, 1);
    let effects = dispatch(Action::SendPrompt("h".into()), &mut app);
    assert!(effects.is_empty());
    assert!(app.agents[&AgentId(0)].question_view.is_none());
    let ctx = app
        .pending_effects
        .drain(..)
        .find_map(|effect| match effect {
            Effect::ProbeClipboardAttachment { ctx, .. } => Some(ctx),
            _ => None,
        })
        .expect("deferred paste must schedule an attachment probe");
    dispatch(
        Action::TaskComplete(TaskResult::ClipboardAttachmentProbed {
            ctx,
            image: crate::app::actions::ProbedAttachment::NoRaster,
            file_urls: None,
        }),
        &mut app,
    );
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    assert_eq!(agent.paste_probe_in_flight, 0);
    assert_eq!(agent.session.queue_len(), 0);
    assert_eq!(
        agent.question_view.as_ref().unwrap().stashed_prompt.text,
        "hello"
    );
    let InputOutcome::Action(action) = agent.submit_question_answers_for_test(true) else {
        panic!("expected current directory");
    };
    let effects = dispatch(action, &mut app);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. }))
    );
    assert_eq!(app.agents[&AgentId(0)].session.queue_len(), 1);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn welcome_bracketed_paste_submission_waits_for_paste_probe() {
    check_welcome_paste(
        crate::clipboard::ClipboardProbeHook::snapshot_unavailable(),
        true,
    );
}

fn check_welcome_paste(hook: crate::clipboard::ClipboardProbeHook, deferred: bool) {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    let mut app = project_picker_app();
    let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    let first = key(KeyCode::Char('h'));
    let InputOutcome::ActionThenForward(action) = app.handle_input(&first) else {
        panic!("expected welcome input");
    };
    let effects = crate::app::root::dispatch::dispatch_before_forward(action, &mut app);
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. }))
    );
    for event in [first, key(KeyCode::Char('2')), key(KeyCode::Backspace)] {
        app.handle_input(&event);
    }
    crate::clipboard::set_clipboard_probe_hook(hook);
    app.handle_input(&Event::Paste("ello".into()));
    crate::clipboard::clear_clipboard_probe_hook();
    let agent = &app.agents[&AgentId(0)];
    assert_eq!(agent.prompt.text(), "hello");
    assert!(agent.question_view.is_none());
    assert_eq!(agent.paste_probe_in_flight, usize::from(deferred));
    let effects = dispatch(Action::SendPrompt("hello".into()), &mut app);
    if deferred {
        assert!(effects.is_empty());
        assert!(app.agents[&AgentId(0)].question_view.is_none());
        let ctx = app
            .pending_effects
            .drain(..)
            .find_map(|effect| match effect {
                Effect::ProbeClipboardAttachment { ctx, .. } => Some(ctx),
                _ => None,
            })
            .expect("deferred paste must schedule an attachment probe");
        dispatch(
            Action::TaskComplete(TaskResult::ClipboardAttachmentProbed {
                ctx,
                image: crate::app::actions::ProbedAttachment::NoRaster,
                file_urls: None,
            }),
            &mut app,
        );
    }
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    assert_eq!(agent.paste_probe_in_flight, 0);
    assert_eq!(agent.session.queue_len(), 0);
    assert_eq!(
        agent.question_view.as_ref().unwrap().stashed_prompt.text,
        "hello"
    );
    let InputOutcome::Action(action) = agent.submit_question_answers_for_test(true) else {
        panic!("expected current directory");
    };
    let effects = dispatch(action, &mut app);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. }))
    );
    assert_eq!(app.agents[&AgentId(0)].session.queue_len(), 1);
}

#[test]
fn welcome_draft_survives_picker_with_model_and_preferred_session_id() {
    use crate::views::question_view::QuestionSelection;

    let mut app = project_picker_app();
    let model_id = grow_runtime::types::ModelId::new("picker-model");
    app.deferred_startup.preferred_session_id = Some("preferred-picker-session".into());
    let effects = dispatch_new_session_inner(&mut app, Some(model_id.clone()));
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::CreateSession { .. }))
    );

    let agent = app.agents.get_mut(&AgentId(0)).expect("placeholder agent");
    agent.question_view.as_mut().unwrap().stashed_prompt =
        crate::views::prompt_widget::StashedPrompt::from_submission(
            "hello".into(),
            Vec::new(),
            Vec::new(),
        );
    agent
        .question_view
        .as_mut()
        .expect("project picker")
        .selections[0] = QuestionSelection::Single(Some(0));
    let outcome = agent.submit_question_answers_for_test(false);
    let crate::app::root::InputOutcome::Action(action) = outcome else {
        panic!("project selection must dispatch an action");
    };

    let effects = dispatch(action, &mut app);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::CreateSession {
            model_id: Some(actual_model),
            preferred_session_id: Some(preferred),
            ..
        } if actual_model == &model_id && preferred == "preferred-picker-session"
    )));
    let agent = &app.agents[&AgentId(0)];
    assert_eq!(agent.prompt.text(), "hello");
    assert_eq!(
        agent.session.queue_len(),
        0,
        "a Welcome draft is not submitted"
    );
}
#[test]
fn new_session_creates_session_for_project_dir() {
    let mut app = test_app();
    app.project_picker_shown = false;
    app.cwd = PathBuf::from("/Users/someone/my-project");
    let effects = dispatch(Action::NewSession, &mut app);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { .. })),
    );
}
#[tokio::test]
async fn project_selected_creates_session_and_sends_prompt() {
    let mut app = project_picker_app();
    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    let dir = std::env::temp_dir();
    let selected = dunce::canonicalize(&dir).unwrap_or(dir);
    let effects = dispatch(
        Action::ProjectSelected {
            path: selected.clone(),
            stashed_prompt: "hello".into(),
            disable_picker: false,
        },
        &mut app,
    );
    assert_eq!(app.agents[&id].session.cwd, selected);
    assert_eq!(app.cwd, selected);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::SetWorkingDir { path } if path == &selected))
    );
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::CreateSession { cwd, .. } if cwd == &selected))
    );
    assert_eq!(app.agents[&id].session.queue_len(), 1);
}

#[test]
fn duplicate_project_selected_consumes_one_create_token() {
    let mut app = project_picker_app();
    dispatch(Action::NewSession, &mut app);
    let id = AgentId(0);
    let first = dunce::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    let effects = dispatch(
        Action::ProjectSelected {
            path: first.clone(),
            stashed_prompt: String::new(),
            disable_picker: false,
        },
        &mut app,
    );
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::CreateSession { .. }))
            .count(),
        1
    );
    let cwd_after_first = app.cwd.clone();
    let second = dunce::canonicalize(env!("CARGO_MANIFEST_DIR"))
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    let late = dispatch(
        Action::ProjectSelected {
            path: second,
            stashed_prompt: "late".into(),
            disable_picker: true,
        },
        &mut app,
    );
    assert!(late.is_empty(), "late selection must be a pure no-op");
    assert_eq!(
        app.cwd, cwd_after_first,
        "late selection must not change cwd"
    );
    assert_eq!(app.agents[&id].session.cwd, cwd_after_first);
    assert!(!app.project_picker_disabled, "late disable must not apply");
}

#[test]
fn project_selection_updates_dashboard_cwd_and_git_snapshot() {
    let mut app = project_picker_app();
    app.dashboard = Some(crate::views::dashboard::DashboardState::new());
    dispatch(Action::NewSession, &mut app);
    let tmp = tempfile::tempdir().expect("temporary git directory");
    std::fs::create_dir(tmp.path().join(".git")).expect("git marker");
    let selected = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let effects = dispatch(
        Action::ProjectSelected {
            path: selected.clone(),
            stashed_prompt: String::new(),
            disable_picker: false,
        },
        &mut app,
    );
    let dashboard = app.dashboard.as_ref().expect("dashboard snapshot");
    assert_eq!(app.cwd, selected);
    assert_eq!(dashboard.cwd, selected);
    assert!(app.cwd_has_git_ancestor);
    assert!(dashboard.cwd_has_git_ancestor);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::SetWorkingDir { path } if path == &selected
    )));
}
#[test]
fn bg_task_killed_no_op_for_unknown_session() {
    let mut app = two_agent_app_with_bg_task();
    let effects = dispatch(
        Action::TaskComplete(TaskResult::BgTaskKilled {
            session_id: "nonexistent".into(),
            task_id: "task-B-1".into(),
            outcome: Some(tools::types::KillOutcome::AlreadyExited),
        }),
        &mut app,
    );
    assert!(effects.is_empty());
    assert!(app.agents[&AgentId(1)].session.bg_tasks["task-B-1"].pending_kill);
}
/// Mutual exclusion: enabling always-approve via the dispatch seam clears
/// the per-session `auto_mode` display flag (always-approve wins).
#[test]
fn set_always_approve_on_clears_session_auto_mode() {
    use crate::app::actions::PermissionModeKind;
    let mut app = test_app_with_agent();
    dispatch(
        Action::SetPermissionMode(PermissionModeKind::Auto),
        &mut app,
    );
    assert!(
        app.agents[&AgentId(0)].session.is_auto(),
        "precondition: active agent is in auto"
    );
    dispatch(
        Action::SetPermissionMode(PermissionModeKind::AlwaysApprove),
        &mut app,
    );
    assert!(app.agents[&AgentId(0)].session.is_always_approve());
    assert!(
        !app.agents[&AgentId(0)].session.is_auto(),
        "enabling always-approve must clear the per-session auto flag (always-approve wins)"
    );
}
/// Selecting a Behavior from the welcome placeholder starts a session and
/// defers the Behavior until the connection is ready.
#[test]
fn set_plan_mode_no_session_starts_with_deferred_behavior() {
    let mut app = test_app_with_agent();
    app.agents.get_mut(&AgentId(0)).unwrap().session.session_id = None;
    let effects = dispatch(
        Action::SetBehaviorMode(tools::types::BehaviorId::Plan),
        &mut app,
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::CreateSession { .. }))
    );
    let agent = app.agents.get(&AgentId(0)).unwrap();
    assert!(agent.session.effective_plan_mode());
    assert_eq!(
        agent.session.deferred_session_mode,
        Some(tools::types::BehaviorId::Plan)
    );
    assert!(!agent.session.plan_mode_active);
}
/// Non-idempotent ON transition emits a serialized Behavior control.
#[test]
fn set_plan_mode_on_from_off_emits_switch_behavior() {
    let mut app = test_app_with_agent();
    let effects = dispatch(
        Action::SetBehaviorMode(tools::types::BehaviorId::Plan),
        &mut app,
    );
    assert_eq!(effects.len(), 1);
    assert!(
        matches!(&effects[0], Effect::SwitchBehavior { mode, .. } if *mode == tools::types::BehaviorId::Plan),
        "expected SwitchBehavior(plan), got: {effects:?}"
    );
    let agent = app.agents.get(&AgentId(0)).unwrap();
    assert!(
        agent.session.effective_plan_mode(),
        "the queued Behavior must project Plan"
    );
}
/// Real-world repro: the peek panel is OPEN for the selected row
/// (it auto-opens on render), and the close is driven END-TO-END
/// through `handle_input` (Ctrl+X twice) exactly as the event loop
/// does. Verifies the selection moves to the next row AND the peek
/// follows it — the path the direct-`dispatch_dashboard_stop` tests
/// above don't exercise.
#[serial_test::serial(GROW_AGENT_DASHBOARD)]
#[test]
fn dashboard_stop_with_peek_open_moves_selection_and_peek_down_one() {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    let mut app = test_app();
    let _ = dispatch_new_session_inner(&mut app, None);
    let _ = dispatch_new_session_inner(&mut app, None);
    let _ = dispatch_new_session_inner(&mut app, None);
    for (i, agent) in app.agents.values_mut().enumerate() {
        agent.display_name = Some(format!("agent-{i}"));
        agent.session.session_id = Some(event_model::SessionId::new(format!("s{i}")));
    }
    open_dashboard(&mut app);
    let order = dashboard_row_order(&app);
    assert!(order.len() >= 3, "need >=3 rows, got {}", order.len());
    let first = order[0].clone();
    let second = order[1].clone();
    app.dashboard.as_mut().unwrap().focus_row(first.clone());
    let area = Rect::new(0, 0, 80, 40);
    let reg = crate::actions::ActionRegistry::defaults();
    let render = |app: &mut AppView| {
        let mut buf = Buffer::empty(area);
        let _ = crate::views::dashboard::render_dashboard(
            &mut buf,
            area,
            app.dashboard.as_mut().unwrap(),
            &mut app.agents,
            &reg,
            None,
            &[],
            false,
            None,
        );
    };
    render(&mut app);
    assert!(
        app.dashboard.as_ref().unwrap().peek.is_some(),
        "peek must auto-open for the selected row",
    );
    dispatch(Action::DashboardDelete, &mut app);
    let effects = dispatch(Action::ConfirmSessionDelete, &mut app);
    assert!(matches!(effects.as_slice(), [Effect::DeleteSession { .. }]));
    let crate::views::dashboard::DashboardRowId::TopLevel(first_id) = &first else {
        panic!("first row should be top-level");
    };
    let session_id = app.agents[first_id]
        .session
        .session_id
        .as_ref()
        .expect("session id")
        .to_string();
    let _ = dispatch_task_result(
        crate::app::actions::TaskResult::DeleteSessionComplete {
            bindings: session_delete_bindings(&app, &(session_id)),
            session_id,
            after: crate::app::actions::AfterSessionDelete::Dashboard,
        },
        &mut app,
    );
    assert!(
        !app.agents.contains_key(first_id),
        "closed agent must be gone"
    );
    assert_eq!(
        app.dashboard.as_ref().unwrap().selected,
        Some(second.clone()),
        "closing with peek open should still select the next row down",
    );
    render(&mut app);
    assert_eq!(
        app.dashboard
            .as_ref()
            .unwrap()
            .peek
            .as_ref()
            .map(|p| p.row.clone()),
        Some(second),
        "peek must follow the selection onto the next row",
    );
}
/// Top-level resolver round-trip via real AgentView.
#[test]
fn session_id_resolver_round_trip_top_level() {
    use crate::views::dashboard::{DashboardRowId, PersistedRowId, SessionIdResolver};
    let app = test_app_with_agent();
    let resolver = SessionIdResolver::from_agents(&app.agents);
    let pid = PersistedRowId::TopLevel {
        session_id: "test-session".into(),
    };
    let live = resolver.resolve(&pid).expect("must resolve");
    assert_eq!(live, DashboardRowId::TopLevel(AgentId(0)));
    let back = resolver.to_persisted(&live).expect("must reverse");
    assert_eq!(back, pid);
    let absent = PersistedRowId::TopLevel {
        session_id: "no-such-session".into(),
    };
    assert!(resolver.resolve(&absent).is_none());
}
/// Subagent resolver round-trip.
#[test]
fn session_id_resolver_round_trip_subagent() {
    use crate::views::dashboard::{DashboardRowId, PersistedRowId, SessionIdResolver};
    let mut app = test_app_with_agent();
    let agent = app.agents.get_mut(&AgentId(0)).unwrap();
    let info = make_test_subagent("child-1", "sa-1");
    agent
        .session
        .subagent_sessions
        .insert(info.child_session_id.to_string(), info);
    let resolver = SessionIdResolver::from_agents(&app.agents);
    let pid = PersistedRowId::Subagent {
        parent_session_id: "test-session".into(),
        child_session_id: "child-1".into(),
    };
    let live = resolver.resolve(&pid).expect("must resolve");
    assert_eq!(
        live,
        DashboardRowId::Subagent {
            parent: AgentId(0),
            child_session_id: "child-1".into(),
        }
    );
    let back = resolver.to_persisted(&live).expect("must reverse");
    assert_eq!(back, pid);
}

#[test]
fn dashboard_commands_stop_and_delete_have_independent_confirmations() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    open_dashboard(&mut app);
    app.dashboard
        .as_mut()
        .unwrap()
        .focus_row(crate::views::dashboard::DashboardRowId::TopLevel(id));
    let prefix = Event::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
    let InputOutcome::ActionThenForward(action) = app.handle_input(&prefix) else {
        panic!("attach selected session");
    };
    dispatch(action, &mut app);
    assert!(matches!(app.handle_input(&prefix), InputOutcome::Changed));
    let InputOutcome::Action(Action::StopSessionWork) = app.handle_input(&prefix) else {
        panic!("stop only");
    };
    assert!(dispatch(Action::StopSessionWork, &mut app).is_empty());
    assert!(app.agents.contains_key(&id));
    assert!(app.session_deletion.is_none());
    app.handle_input(&prefix);
    let InputOutcome::Action(Action::DeleteCurrentSession) = app.handle_input(&Event::Key(
        KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
    )) else {
        panic!("explicit delete command");
    };
    dispatch(Action::DeleteCurrentSession, &mut app);
    assert!(app.session_deletion.is_some());
    // Unrelated letters and a held confirm never fall through to a composer.
    let draft = app.agents[&id].prompt.text().to_string();
    app.handle_input(&Event::Key(KeyEvent::new(
        KeyCode::Char('a'),
        KeyModifiers::NONE,
    )));
    assert_eq!(app.agents[&id].prompt.text(), draft);
    let mut held = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    held.kind = crossterm::event::KeyEventKind::Repeat;
    assert!(matches!(
        app.handle_input(&Event::Key(held)),
        InputOutcome::Changed
    ));
    assert!(app.session_deletion.is_some());
    let InputOutcome::Action(Action::ConfirmSessionDelete) = app.handle_input(&Event::Key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
    )) else {
        panic!("explicit confirmation");
    };
    assert!(matches!(
        dispatch(Action::ConfirmSessionDelete, &mut app).as_slice(),
        [Effect::DeleteSession { .. }]
    ));
}

#[test]
fn session_deletion_confirmation_keeps_original_target_after_focus_changes() {
    let mut app = test_app_with_agent();
    let original = AgentId(0);
    app.agents
        .get_mut(&original)
        .unwrap()
        .prompt
        .set_text("keep original draft");
    dispatch(Action::DeleteCurrentSession, &mut app);
    let bindings = session_delete_bindings(&app, "test-session");
    let peer = AgentId(1);
    let peer_session = make_test_agent_session(&app, peer, "peer-session");
    app.agents
        .insert(peer, AgentView::new(peer_session, ScrollbackState::new()));
    app.active_view = ActiveView::Agent(peer);
    let effects = dispatch(Action::ConfirmSessionDelete, &mut app);
    assert!(
        matches!(effects.as_slice(), [Effect::DeleteSession { session_id, bindings: actual, after: crate::app::actions::AfterSessionDelete::Stay, .. }] if session_id == "test-session" && actual == &bindings)
    );
    assert_eq!(app.agents[&original].prompt.text(), "keep original draft");
    dispatch(
        Action::TaskComplete(TaskResult::DeleteSessionComplete {
            session_id: "test-session".into(),
            bindings,
            after: crate::app::actions::AfterSessionDelete::Stay,
        }),
        &mut app,
    );
    assert!(!app.agents.contains_key(&original));
    assert_eq!(app.active_view, ActiveView::Agent(peer));
    assert!(dispatch(Action::ConfirmSessionDelete, &mut app).is_empty());
}

#[test]
fn session_deletion_confirmation_rejects_rebound_or_new_local_writers() {
    for same_session in [false, true] {
        let mut app = test_app_with_agent();
        dispatch(Action::DeleteCurrentSession, &mut app);
        app.agents.get_mut(&AgentId(0)).unwrap().unbind_session_id();
        app.agents
            .get_mut(&AgentId(0))
            .unwrap()
            .bind_session_id(event_model::SessionId::new(if same_session {
                "test-session"
            } else {
                "replacement"
            }));
        assert!(dispatch(Action::ConfirmSessionDelete, &mut app).is_empty());
        assert!(app.agents.contains_key(&AgentId(0)));
        assert!(app.session_deletion.is_none());
    }
    let mut app = test_app_with_agent();
    dispatch(Action::DeleteCurrentSession, &mut app);
    let new_owner = AgentId(1);
    let session = make_test_agent_session(&app, new_owner, "test-session");
    app.agents
        .insert(new_owner, AgentView::new(session, ScrollbackState::new()));
    assert!(dispatch(Action::ConfirmSessionDelete, &mut app).is_empty());
    assert_eq!(app.agents.len(), 2);
}

#[test]
fn session_deletion_modal_is_persistent_visible_and_clickable_on_small_terminals() {
    use crossterm::event::{Event, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{buffer::Buffer, layout::Rect};
    let mut app = test_app_with_agent();
    dispatch(Action::DeleteCurrentSession, &mut app);
    // Prefix expiry and time maintenance cannot dismiss or confirm this modal.
    app.maintain_ui(Instant::now() + std::time::Duration::from_secs(10));
    assert!(app.session_deletion.is_some());
    let mut buf = Buffer::empty(Rect::new(0, 0, 80, 24));
    app.session_deletion
        .as_mut()
        .unwrap()
        .render(&mut buf, Rect::new(0, 0, 80, 24));
    let lines: Vec<String> = (0..24)
        .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect())
        .collect();
    assert!(lines.iter().any(|line| line.contains("test-session")));
    assert!(lines.iter().any(|line| line.contains("Cannot be undone")));
    let (row, column) = lines
        .iter()
        .enumerate()
        .find_map(|(y, line)| {
            line.find("Y Delete permanently")
                .map(|x| (y as u16, x as u16))
        })
        .expect("visible confirm button");
    assert!(matches!(
        app.handle_input(&Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE
        })),
        InputOutcome::Action(Action::ConfirmSessionDelete)
    ));
    assert!(matches!(
        dispatch(Action::ConfirmSessionDelete, &mut app).as_slice(),
        [Effect::DeleteSession { .. }]
    ));
}

#[test]
fn session_commands_busy_close_or_delete_requires_stop_first() {
    let mut app = test_app_with_agent();
    app.agents.get_mut(&AgentId(0)).unwrap().session.state = AgentState::TurnRunning;
    assert!(dispatch(Action::CloseCurrentSession, &mut app).is_empty());
    assert!(dispatch(Action::DeleteCurrentSession, &mut app).is_empty());
    assert!(app.session_deletion.is_none());
}

#[test]
fn session_deletion_and_exit_preserve_global_resize_state() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let mut app = test_app_with_agent();
    let id = AgentId(0);
    let child = AgentView::new(
        make_test_agent_session(&app, AgentId(8), "resize-child"),
        ScrollbackState::new(),
    );
    app.agents
        .get_mut(&id)
        .unwrap()
        .subagent_views
        .insert("resize-child".into(), Box::new(child));
    app.current_ui.compact_mode = false;
    app.last_known_terminal_rows = 60;
    app.apply_effective_compact();
    app.agents.get_mut(&id).unwrap().terminal_size_stale = false;
    app.agents
        .get_mut(&id)
        .unwrap()
        .subagent_views
        .get_mut("resize-child")
        .unwrap()
        .terminal_size_stale = false;
    dispatch(Action::DeleteCurrentSession, &mut app);
    assert!(app.session_deletion.is_some());
    app.handle_input(&Event::Resize(80, 18));
    assert_eq!(app.last_known_terminal_rows, 18);
    assert!(app.appearance.prompt.compact);
    assert!(app.agents[&id].terminal_size_stale);
    assert!(app.agents[&id].subagent_views["resize-child"].terminal_size_stale);
    assert!(app.session_deletion.is_some());
    let quit = Event::Key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    app.handle_input(&quit);
    let InputOutcome::Action(action) = app.handle_input(&quit) else {
        panic!("quit owns confirmation");
    };
    dispatch(action, &mut app);
    assert!(app.exit_suspension.is_some());
    app.handle_input(&Event::Resize(120, 60));
    assert_eq!(app.last_known_terminal_rows, 60);
    assert!(!app.appearance.prompt.compact);
}
