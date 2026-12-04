//! Unit tests for [`super`] — minimal mode's commit pipeline.
//!
//! Split out of `commit.rs` to keep the production module scannable; the
//! `#[path]` attribute there keeps this a plain child module (`super::*` still
//! reaches the private items under test).

use super::*;
use pager::scrollback::block::RenderBlock;
use pager::scrollback::blocks::{NoticeCategory, NoticeTone};
use pager::scrollback::entry::ScrollbackEntry;
use pager::scrollback::state::ScrollbackState;
use ratatui::style::Color;

#[test]
fn semantic_rows_drop_layout_padding_but_keep_wide_glyphs_and_shading() {
    use ratatui::buffer::Buffer;

    let mut buf = Buffer::empty(Rect::new(0, 0, 6, 3));
    buf.set_string(0, 0, "key:", Style::default());
    buf.set_string(0, 1, "世界", Style::default());
    buf.set_style(Rect::new(0, 2, 6, 1), Style::default().bg(Color::Blue));
    let rows = buffer_to_semantic_rows(&buf, &[], &[false; 3], &[None; 3]);
    assert_eq!(rows.len(), 3);
    assert!(rows[0].ansi.contains("key:"));
    assert!(!rows[0].ansi.contains("key:  "));
    assert!(rows[1].ansi.contains("世界"));
    assert_eq!(rows[1].ansi.matches('世').count(), 1);
    assert!(!rows[1].fills_width);
    assert!(rows[2].ansi.contains("      "));
    assert!(rows[2].fills_width);
}

#[test]
fn semantic_rows_keep_source_trailing_spaces_before_layout_pad() {
    use ratatui::buffer::Buffer;

    let mut buf = Buffer::empty(Rect::new(0, 0, 8, 1));
    buf.set_string(0, 0, "a  ", Style::default());
    let rows = buffer_to_semantic_rows(&buf, &[], &[false], &[Some(3)]);
    assert!(rows[0].ansi.contains("a  \x1b[0m"), "{:?}", rows[0]);
    assert!(!rows[0].ansi.contains("a       "));
}

#[test]
fn semantic_wrap_keeps_link_state_until_continuation_is_painted() {
    use ratatui::buffer::Buffer;

    let mut buf = Buffer::empty(Rect::new(0, 0, 4, 2));
    buf.set_string(0, 0, "abcd", Style::default());
    buf.set_string(0, 1, "ef", Style::default());
    let url: std::sync::Arc<str> = "file:///full/unshortened/path".into();
    let links = [
        LinkSpan {
            row: 0,
            col_start: 0,
            col_end: 4,
            url: url.clone(),
            id: Some(42),
        },
        LinkSpan {
            row: 1,
            col_start: 0,
            col_end: 2,
            url,
            id: Some(42),
        },
    ];
    let rows = buffer_to_semantic_rows(&buf, &links, &[true, false], &[None; 2]);
    assert!(rows[0].fills_width && rows[0].soft_wrap);
    assert!(
        rows[0]
            .ansi
            .contains("\x1b]8;id=42;file:///full/unshortened/path\x07")
    );
    assert!(!rows[0].ansi.contains("\x1b]8;;\x07"));
    assert!(rows[1].ansi.contains("ef\x1b]8;;\x07"));
}

fn test_cwd() -> &'static std::path::Path {
    std::path::Path::new("/test/session")
}

fn finalized(text: &str) -> ScrollbackEntry {
    ScrollbackEntry::new(RenderBlock::stub(text, Color::Blue))
}

fn running(text: &str) -> ScrollbackEntry {
    ScrollbackEntry::running(RenderBlock::stub(text, Color::Blue))
}

fn default_appearance() -> AppearanceConfig {
    committed_appearance(&AppearanceConfig::default())
}

fn collapsed_appearance() -> AppearanceConfig {
    committed_appearance(&AppearanceConfig {
        minimal_collapse_thinking: true,
        ..Default::default()
    })
}

#[test]
fn live_tail_stamping_uses_the_selected_child_then_the_root() {
    use pager::app::root::ActiveView;
    use pager::app::session::AgentId;

    let mut app = minimal_api::test_minimal_app();
    app.appearance.minimal_collapse_thinking = true;
    let mut root = minimal_api::test_agent_view(Some("root"), "/tmp/root".into());
    let mut child = minimal_api::test_agent_view(Some("child"), "/tmp/child".into());
    child.session.id = AgentId(1);
    root.scrollback
        .push(ScrollbackEntry::running(RenderBlock::thinking(
            "root thought",
        )));
    child
        .scrollback
        .push(ScrollbackEntry::running(RenderBlock::thinking(
            "child thought",
        )));
    root.subagent_views.insert("child".into(), Box::new(child));
    root.active_subagent = Some("child".into());
    app.agents.insert(AgentId(0), root);
    app.active_view = ActiveView::Agent(AgentId(0));

    prepare_live_tail_display(&mut app);
    let root = &app.agents[&AgentId(0)];
    assert_eq!(
        root.scrollback.get(0).unwrap().display_mode(),
        DisplayMode::Truncated
    );
    assert_eq!(
        root.subagent_views["child"]
            .scrollback
            .get(0)
            .unwrap()
            .display_mode(),
        DisplayMode::Collapsed
    );

    app.agents.get_mut(&AgentId(0)).unwrap().active_subagent = None;
    prepare_live_tail_display(&mut app);
    assert_eq!(
        app.agents[&AgentId(0)]
            .scrollback
            .get(0)
            .unwrap()
            .display_mode(),
        DisplayMode::Collapsed
    );
}

#[test]
fn new_visible_epoch_retries_a_failed_native_commit() {
    use pager::app::root::ActiveView;
    use pager::app::session::AgentId;

    let mut app = minimal_api::test_minimal_app();
    let mut root = minimal_api::test_agent_view(Some("root"), "/tmp/root".into());
    root.scrollback.push(finalized("history"));
    let first_id = root.scrollback.get(0).unwrap().id;
    assert_eq!(
        commit_leading_run(&mut root.scrollback, false, |_, _| true),
        1
    );
    app.agents.insert(AgentId(0), root);
    app.active_view = ActiveView::Agent(AgentId(0));
    let owner = minimal_api::minimal_visible_owner(&app).unwrap();
    minimal_api::begin_minimal_visible_epoch(&mut app, Some(owner));
    let state = &mut app.agents.get_mut(&AgentId(0)).unwrap().scrollback;
    assert_eq!(scan_frontier(state, false).tail_start, 1);
    assert_eq!(commit_leading_run(state, false, |_, _| false), 0);
    assert!(!minimal_api::is_committed(state, state.get(0).unwrap()));
    assert_eq!(minimal_api::minimal_failed_frontier(state), Some(first_id));
    assert_eq!(scan_frontier(state, false).tail_start, 0);
    assert_eq!(commit_leading_run(state, false, |_, _| true), 1);
    assert!(minimal_api::is_committed(state, state.get(0).unwrap()));
}

#[test]
fn live_tail_is_stamped_before_the_first_height_measurement() {
    let mut state = ScrollbackState::new();
    state.push(ScrollbackEntry::running(RenderBlock::thinking(
        "a long streaming thought",
    )));
    assert_eq!(
        state.get(0).unwrap().display_mode(),
        DisplayMode::Truncated,
        "streaming thoughts begin in the retained renderer's truncated mode"
    );

    stamp_live_tail_display_modes(&mut state, &collapsed_appearance());

    assert_eq!(
        state.get(0).unwrap().display_mode(),
        DisplayMode::Collapsed,
        "Minimal sizing sees the same mode that commit will print"
    );
}

#[test]
fn history_browser_pauses_native_writes_and_returns_only_unprinted_live_ids() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use pager::app::root::ActiveView;
    use pager::app::session::AgentId;
    use pager::render::draw::{TermWriter, WriterSync};
    use std::io::Write as _;

    let mut app = minimal_api::test_minimal_app();
    minimal_api::set_screen_mode_minimal_for_test(&mut app);
    let mut root = minimal_api::test_agent_view(Some("history-native"), "/tmp/root".into());
    let recent = root.scrollback.push(finalized("RECENT-LIVE"));
    app.agents.insert(AgentId(0), root);
    app.active_view = ActiveView::Agent(AgentId(0));
    let owner = minimal_api::minimal_visible_owner(&app).unwrap();
    minimal_api::begin_minimal_visible_epoch(&mut app, Some(owner.clone()));

    // Use the existing commit callback fixture to record emitted IDs. A fixed
    // Crossterm terminal separately catches any submissions from commit_active
    // while browsing; real native-screen restoration belongs to the PTY run.
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = TermWriter::new(tx, WriterSync::new()).unwrap();
    let mut terminal = ratatui_inline::Terminal::with_options(
        ratatui::backend::CrosstermBackend::new(writer),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 40, 4)),
        },
    )
    .unwrap();
    let frame = pager::motion::FrameStamp::default();
    let mut printed = Vec::new();
    let mut commit_ids = |sb: &mut ScrollbackState| {
        commit_leading_run(sb, false, |sb, index| {
            printed.push(sb.get(index).unwrap().id);
            true
        })
    };
    assert_eq!(
        commit_ids(&mut app.agents.get_mut(&AgentId(0)).unwrap().scrollback),
        1
    );
    assert!(minimal_api::is_committed(
        &app.agents[&AgentId(0)].scrollback,
        app.agents[&AgentId(0)]
            .scrollback
            .get_by_id(recent)
            .unwrap(),
    ));

    app.handle_input(&Event::Key(KeyEvent::new(
        KeyCode::PageUp,
        KeyModifiers::NONE,
    )));
    assert!(minimal_api::minimal_history_browsing(&app));
    let new_live = {
        let sb = &mut app.agents.get_mut(&AgentId(0)).unwrap().scrollback;
        minimal_api::prepend_committed_history_for_test(sb, "OLDER-PAGE");
        sb.push(finalized("NEW-LIVE"))
    };
    assert!(!commit_active(&mut app, &mut terminal, frame));
    terminal.backend_mut().flush().unwrap();
    assert_eq!(
        rx.try_iter().count(),
        0,
        "browsing must freeze native output"
    );
    assert_eq!(minimal_api::minimal_printed_owner(&app), Some(&owner));
    let sb = &app.agents[&AgentId(0)].scrollback;
    assert!(
        sb.iter_entries()
            .all(|(id, entry)| { minimal_api::is_committed(sb, entry) == (id != new_live) })
    );

    app.handle_input(&Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(!minimal_api::minimal_history_browsing(&app));
    assert_eq!(
        commit_ids(&mut app.agents.get_mut(&AgentId(0)).unwrap().scrollback),
        1
    );
    let sb = &app.agents[&AgentId(0)].scrollback;
    assert!(
        sb.iter_entries()
            .all(|(_, entry)| minimal_api::is_committed(sb, entry))
    );
    assert_eq!(minimal_api::minimal_printed_owner(&app), Some(&owner));
    assert_eq!(
        commit_ids(&mut app.agents.get_mut(&AgentId(0)).unwrap().scrollback),
        0
    );
    assert_eq!(
        printed,
        vec![recent, new_live],
        "old pages and recent IDs never replay"
    );
}

/// Run a commit pass for a RUNNING turn, returning the emitted indices.
fn commit_collect(state: &mut ScrollbackState) -> Vec<usize> {
    let mut seen = Vec::new();
    commit_leading_run(state, true, |_, i| {
        seen.push(i);
        true
    });
    seen
}

#[test]
fn commits_leading_finalized_run_and_stops_at_running() {
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    s.push(finalized("b"));
    s.push(running("c"));
    s.push(finalized("d")); // after the running block — must NOT commit yet

    assert_eq!(commit_collect(&mut s), vec![0, 1]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 2);
    assert!(minimal_api::is_committed(&s, s.get(0).unwrap()));
    assert!(minimal_api::is_committed(&s, s.get(1).unwrap()));
    assert!(!minimal_api::is_committed(&s, s.get(2).unwrap()));
    assert!(!minimal_api::is_committed(&s, s.get(3).unwrap()));

    // Finalize "c"; the next pass commits "c" then "d".
    s.get_mut(2).unwrap().mark_completed();
    assert_eq!(commit_collect(&mut s), vec![2, 3]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 4);
}

#[test]
fn pending_user_input_holds_the_frontier() {
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    let tool = s.push(finalized("tool")); // finalized but awaiting permission
    s.push(finalized("after"));
    assert!(s.set_pending_user_input(tool, true));

    // Stops before the pending tool, even though it (and "after") are finalized.
    assert_eq!(commit_collect(&mut s), vec![0]);

    // Resolving the prompt releases the rest of the run.
    assert!(s.set_pending_user_input(tool, false));
    assert_eq!(commit_collect(&mut s), vec![1, 2]);
}

#[test]
fn running_agent_message_commits_once_a_later_block_exists() {
    // The tracker leaves an agent message's `is_running` flag set until turn
    // end (handle_tool_call resets current_agent_msg without finishing the
    // entry when a tool follows). Minimal must still commit that message
    // mid-turn once a later block proves it's complete — otherwise the rest
    // of the turn piles up in the fixed-height live tail and scrolls instead
    // of accumulating into native scrollback.
    let mut s = ScrollbackState::new();
    s.push(ScrollbackEntry::running(RenderBlock::agent_message(
        "answer text",
    )));

    // While it's the last entry it may still be streaming → stays live.
    assert_eq!(commit_collect(&mut s), Vec::<usize>::new());
    assert_eq!(minimal_api::commit_scan_cursor(&s), 0);

    // A later block (the tracker moved on) proves the message is done → it
    // commits even though its is_running flag still lingers. The new
    // last/running entry stays in the live tail.
    s.push(running("tool"));
    assert_eq!(commit_collect(&mut s), vec![0]);
    assert!(minimal_api::is_committed(&s, s.get(0).unwrap()));
    assert!(!minimal_api::is_committed(&s, s.get(1).unwrap()));
}

#[test]
fn running_tool_still_holds_the_frontier_even_with_a_later_block() {
    // The agent-message relaxation must NOT extend to tools: a running tool
    // can still update its result, so committing it (print-once) would lose
    // the update. It holds the frontier regardless of later blocks.
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    s.push(running("running tool")); // stub == not an AgentMessage
    s.push(finalized("after"));
    assert_eq!(commit_collect(&mut s), vec![0]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 1);
}

fn coordination_row(phase: pager::scrollback::blocks::tool::CoordinationPhase) -> ScrollbackEntry {
    use pager::scrollback::blocks::tool::{CoordinationPhase, CoordinationRow, OtherToolCallBlock};
    let title = if phase == CoordinationPhase::Terminal {
        "Answered session peer"
    } else {
        "Answering session peer"
    };
    let mut block = OtherToolCallBlock::new(title, "")
        .with_output("Inquiry ID: one\nQuestion: status?\nAnswer: working");
    block.coordination = Some(CoordinationRow {
        source_session_id: "peer".into(),
        inquiry_id: "one".into(),
        phase,
    });
    ScrollbackEntry::new(RenderBlock::ToolCall(ToolCallBlock::Other(block)))
}

#[test]
fn coordination_holds_native_frontier_until_its_own_terminal_not_primary_turn_end() {
    use pager::scrollback::blocks::tool::CoordinationPhase;
    for turn_running in [false, true] {
        for is_last in [false, true] {
            for phase in [CoordinationPhase::Received, CoordinationPhase::Approved] {
                for animated in [false, true] {
                    let mut entry = coordination_row(phase);
                    entry.is_running = animated;
                    assert!(!is_committable(&entry, turn_running, is_last));
                }
            }
            assert!(is_committable(
                &coordination_row(CoordinationPhase::Terminal),
                turn_running,
                is_last
            ));
        }
    }
}

#[test]
fn coordination_idle_start_is_live_and_only_answered_is_committed_once() {
    use pager::scrollback::blocks::tool::CoordinationPhase;
    let mut state = ScrollbackState::new();
    let id = state.push(coordination_row(CoordinationPhase::Received));
    state.set_entry_running(id, true);
    let mut printed = Vec::new();
    commit_leading_run(&mut state, false, |_, index| {
        printed.push(index);
        true
    });
    assert!(
        printed.is_empty(),
        "Answering must not be frozen in native history"
    );
    assert_eq!(scan_frontier(&state, false).tail_start, 0);

    state.get_by_id_mut(id).unwrap().block = coordination_row(CoordinationPhase::Terminal).block;
    state.finish_running(id);
    commit_leading_run(&mut state, false, |_, index| {
        printed.push(index);
        true
    });
    commit_leading_run(&mut state, false, |_, index| {
        printed.push(index);
        true
    });
    assert_eq!(printed, vec![0]);
    assert_eq!(state.len(), 1);
    assert_eq!(state.get(0).unwrap().id, id);
    assert!(!scan_frontier(&state, false).will_commit);
}

#[test]
fn coordination_interrupted_terminal_releases_later_native_history() {
    use pager::scrollback::blocks::tool::CoordinationPhase;
    let mut state = ScrollbackState::new();
    let id = state.push(coordination_row(CoordinationPhase::Received));
    state.push(finalized("later normal turn"));
    // Replay alone does not prove the inquiry is running or finished.
    assert!(!state.get_by_id(id).unwrap().is_running);
    assert!(commit_collect(&mut state).is_empty());
    let mut interrupted = coordination_row(CoordinationPhase::Terminal);
    let RenderBlock::ToolCall(ToolCallBlock::Other(block)) = &mut interrupted.block else {
        panic!()
    };
    block.name = "Unable to answer session peer".into();
    block.error = Some("target_restarted".into());
    state.get_by_id_mut(id).unwrap().block = interrupted.block;
    assert_eq!(commit_collect(&mut state), vec![0, 1]);
    assert!(commit_collect(&mut state).is_empty());
}

#[test]
fn coordination_minimal_default_is_one_line_for_start_and_finish() {
    use pager::scrollback::blocks::tool::CoordinationPhase;
    for phase in [
        CoordinationPhase::Received,
        CoordinationPhase::Approved,
        CoordinationPhase::Terminal,
    ] {
        let mut state = ScrollbackState::new();
        state.push(coordination_row(phase));
        stamp_live_tail_display_modes(&mut state, &default_appearance());
        assert_eq!(state.get(0).unwrap().display_mode(), DisplayMode::Collapsed);
    }
}

#[test]
fn plan_body_anchored_above_a_parked_tool_commits_while_it_is_still_running() {
    let mut s = ScrollbackState::new();
    s.push(finalized("user prompt"));
    let tool = s.push(running("plan_control")); // parked on the decision
    s.insert_block_before(tool, RenderBlock::agent_message("PLAN BODY"));

    // Prompt + plan commit; the running tool row still holds the frontier.
    assert_eq!(commit_collect(&mut s), vec![0, 1]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 2);
    assert!(matches!(
        s.get(1).map(|e| &e.block),
        Some(RenderBlock::AgentMessage(_))
    ));
    assert!(minimal_api::is_committed(&s, s.get(1).unwrap()));
    assert!(!minimal_api::is_committed(&s, s.get(2).unwrap()));

    // Answering the prompt finalizes the tool row, which then commits once,
    // in its finished form — and the plan is NOT re-emitted.
    s.get_mut(2).unwrap().mark_completed();
    assert_eq!(commit_collect(&mut s), vec![2]);
    assert!(!scan_frontier(&s, false).will_commit);
}

#[test]
fn anchored_plan_body_is_not_left_in_the_live_tail() {
    // Whatever the commit pass prints must leave the live tail, or the plan is
    // painted under the prompt AND printed above it.
    let mut s = ScrollbackState::new();
    s.push(finalized("user prompt"));
    let tool = s.push(running("plan_control"));
    s.insert_block_before(tool, RenderBlock::agent_message("PLAN BODY"));

    // Sizing pass: the tail is just the tool row (index 2), and a commit is
    // pending for the two entries above it.
    let before = scan_frontier(&s, true);
    assert_eq!(before.tail_start, 2, "plan is excluded from the live tail");
    assert!(before.will_commit);

    commit_leading_run(&mut s, true, |_, _| true);

    // Commit pass: same tail, nothing left to print.
    let after = scan_frontier(&s, true);
    assert_eq!(after.tail_start, before.tail_start, "tail must not move");
    assert!(!after.will_commit);
}

#[test]
fn revised_plan_anchors_to_its_own_tool_row_and_neither_plan_re_emits() {
    let mut s = ScrollbackState::new();
    let tool1 = s.push(running("plan_control #1"));
    s.insert_block_before(tool1, RenderBlock::agent_message("PLAN ONE"));
    assert_eq!(commit_collect(&mut s), vec![0]); // plan one

    s.get_mut(1).unwrap().mark_completed();
    let tool2 = s.push(running("plan_control #2"));
    s.insert_block_before(tool2, RenderBlock::agent_message("PLAN TWO"));

    // Tool #1 and plan two commit; tool #2 holds the frontier.
    assert_eq!(commit_collect(&mut s), vec![1, 2]);
    // A third pass re-emits nothing.
    assert!(commit_collect(&mut s).is_empty());
    assert_eq!(minimal_api::commit_scan_cursor(&s), 3);
}

#[test]
fn bg_task_started_commits_while_running_and_does_not_wedge_frontier() {
    // A fresh background task is pushed as a running "started" block
    // (`set_last_running(true)`). Its `is_running` flag is animation-only —
    // the block is a finalized lifecycle event whose content never changes —
    // so it must commit immediately even mid-turn. Otherwise it wedges the
    // frontier and the task (plus everything after it) stays hidden in the
    // live tail until the task finishes (the reported dogfood bug).
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    s.push(ScrollbackEntry::running(RenderBlock::bg_task(
        "sleep 60", "task-1",
    )));
    s.push(running("later tool")); // more turn output after the bg task

    // "a" + the running bg task commit; only the trailing running tool stays.
    assert_eq!(commit_collect(&mut s), vec![0, 1]);
    assert!(minimal_api::is_committed(&s, s.get(1).unwrap()));
    assert!(!minimal_api::is_committed(&s, s.get(2).unwrap()));
}

#[test]
fn bg_task_started_commits_as_last_running_entry() {
    // Even as the last entry of a still-running turn the bg "started" block
    // commits — a lifecycle block never streams more content (completion is
    // a separate block).
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    s.push(ScrollbackEntry::running(RenderBlock::bg_task(
        "sleep 60", "task-1",
    )));
    assert_eq!(commit_collect(&mut s), vec![0, 1]);
}

#[test]
fn no_double_commit_after_mid_list_shift_remove() {
    let mut s = ScrollbackState::new();
    let a = s.push(finalized("a"));
    s.push(finalized("b"));
    s.push(finalized("c"));
    assert_eq!(commit_collect(&mut s), vec![0, 1, 2]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 3);

    // Remove an already-committed entry below the cursor (shift_remove shifts
    // the remaining indices down). The cursor is clamped; the per-entry
    // `committed` flags travel with "b"/"c", so neither is re-emitted.
    assert!(s.remove_entry(a));
    s.push(finalized("d")); // now at index 2

    assert_eq!(commit_collect(&mut s), vec![2]);
    assert!(minimal_api::is_committed(&s, s.get(0).unwrap())); // b
    assert!(minimal_api::is_committed(&s, s.get(1).unwrap())); // c
    assert!(minimal_api::is_committed(&s, s.get(2).unwrap())); // d
}

#[test]
fn mid_list_removal_below_cursor_does_not_strand_uncommitted_entries() {
    // Regression (review bug 2): a committed placeholder ("Loading
    // session...") is removed AFTER new uncommitted entries were appended
    // past the cursor — the `/resume` / reconnect `SessionLoaded` ordering.
    // Removing below the cursor shifts the uncommitted entries down one;
    // without the cursor decrement in `remove_entry` the first of them
    // slid below the cursor and was never committed NOR drawn in the live
    // tail (silently missing from minimal mode).
    let mut s = ScrollbackState::new();
    s.push(finalized("old-1"));
    let placeholder = s.push(finalized("Loading session..."));

    // A draw commits both; cursor = 2.
    let mut seen = Vec::new();
    commit_leading_run(&mut s, false, |_, i| {
        seen.push(i);
        true
    });
    assert_eq!(seen, vec![0, 1]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 2);

    // Replay appends entries, then the placeholder is removed in the same
    // event cycle (before the next commit pass).
    s.push(finalized("replayed-A"));
    s.push(finalized("replayed-B"));
    assert!(s.remove_entry(placeholder));
    // The cursor moved down with the shifted entries.
    assert_eq!(minimal_api::commit_scan_cursor(&s), 1);

    // The next pass commits BOTH replayed entries — none stranded.
    let mut seen = Vec::new();
    commit_leading_run(&mut s, false, |_, i| {
        seen.push(i);
        true
    });
    assert_eq!(seen, vec![1, 2]);
    assert!(minimal_api::is_committed(&s, s.get(1).unwrap())); // replayed-A
    assert!(minimal_api::is_committed(&s, s.get(2).unwrap())); // replayed-B
}

#[test]
fn pending_user_input_holds_the_frontier_even_when_idle() {
    // A block awaiting a permission / question answer must never commit,
    // even if the turn state reads idle (e.g. a prompt outliving its turn):
    // its rendered form still changes when the prompt resolves, and a
    // committed copy is frozen. The idle relaxation only applies to
    // *stale-running* flags, not pending-input marks.
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    let tool = s.push(finalized("tool"));
    assert!(s.set_pending_user_input(tool, true));

    let mut seen = Vec::new();
    commit_leading_run(&mut s, false, |_, i| {
        seen.push(i);
        true
    });
    assert_eq!(seen, vec![0], "pending entry must hold the frontier");
    assert!(!minimal_api::is_committed(&s, s.get(1).unwrap()));

    // Resolving the prompt releases it.
    assert!(s.set_pending_user_input(tool, false));
    let mut seen = Vec::new();
    commit_leading_run(&mut s, false, |_, i| {
        seen.push(i);
        true
    });
    assert_eq!(seen, vec![1]);
}

#[test]
fn failed_emit_leaves_entry_uncommitted_for_retry() {
    // Regression (bugbot "Committed flag set on IO failure"): a terminal
    // write failure must NOT mark the entry committed — print-once means a
    // marked-but-unprinted block can never be emitted again. The walk stops
    // with the cursor before the failed entry and retries next frame.
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    s.push(finalized("b"));

    // First pass: the emit fails on the first entry.
    let mut calls = 0usize;
    let n = commit_leading_run(&mut s, false, |_, _| {
        calls += 1;
        false
    });
    assert_eq!(n, 0, "nothing committed on failure");
    assert_eq!(calls, 1, "walk stops at the first failure");
    assert!(!minimal_api::is_committed(&s, s.get(0).unwrap()));
    assert_eq!(minimal_api::commit_scan_cursor(&s), 0, "cursor holds");
    let live = scan_frontier(&s, false);
    assert_eq!(
        live.tail_start, 0,
        "the failed entry must remain in the live tail"
    );
    assert!(
        !live.will_commit,
        "the current frame must not keep predicting a write that already failed"
    );

    // Retry pass succeeds and commits both.
    let n = commit_leading_run(&mut s, false, |_, _| true);
    assert_eq!(n, 2);
    assert!(minimal_api::is_committed(&s, s.get(0).unwrap()));
    assert!(minimal_api::is_committed(&s, s.get(1).unwrap()));
}

#[test]
fn scan_frontier_mirrors_commit_leading_run() {
    // `scan_frontier` (read-only: viewport sizing + the will-commit gate)
    // must agree exactly with the mutating walk, in every phase.
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    s.push(finalized("b"));
    s.push(running("c"));
    s.push(finalized("d"));

    // Pre-commit: the pass would commit a+b and stop at the running entry.
    let scan = scan_frontier(&s, true);
    assert!(scan.will_commit);
    assert_eq!(scan.tail_start, 2);

    let n = commit_leading_run(&mut s, true, |_, _| true);
    assert_eq!(n, 2);
    assert_eq!(minimal_api::commit_scan_cursor(&s), scan.tail_start);

    // Post-commit: nothing left to commit; the tail starts at the cursor.
    let scan = scan_frontier(&s, true);
    assert!(!scan.will_commit);
    assert_eq!(scan.tail_start, 2);

    // Idle with no entries pending: everything committable.
    let scan = scan_frontier(&s, false);
    assert!(scan.will_commit);
    assert_eq!(scan.tail_start, 4);
}

#[test]
fn remove_from_below_frontier_then_push_still_commits() {
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    s.push(finalized("b"));
    s.push(finalized("c"));
    assert_eq!(commit_collect(&mut s), vec![0, 1, 2]);

    // Rewind: drop everything from index 1 (keep only "a"). Without the
    // cursor clamp this would strand the cursor at 3 and silently skip the
    // next pushes.
    let removed = s.remove_from(1);
    assert_eq!(removed.len(), 2);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 1);

    s.push(finalized("d")); // index 1
    assert_eq!(commit_collect(&mut s), vec![1]);
}

#[test]
fn btw_block_emits_once_across_repeated_frontier_passes() {
    let mut s = ScrollbackState::new();
    s.push(ScrollbackEntry::new(RenderBlock::Btw(
        pager::scrollback::blocks::BtwBlock::new("original question", "original answer"),
    )));

    let mut emitted = Vec::new();
    assert_eq!(
        commit_leading_run(&mut s, false, |state, i| {
            let RenderBlock::Btw(block) = &state.get(i).unwrap().block else {
                panic!("expected Btw block")
            };
            assert_eq!(block.question, "original question");
            assert_eq!(block.content().text(), "original answer");
            emitted.push(i);
            true
        }),
        1
    );
    assert!(minimal_api::is_committed(&s, s.get(0).unwrap()));

    assert_eq!(
        commit_leading_run(&mut s, false, |_, i| {
            emitted.push(i);
            true
        }),
        0
    );
    assert_eq!(emitted, vec![0]);
    assert!(!scan_frontier(&s, false).will_commit);
}

#[test]
fn commit_leading_run_advances_frontier_and_marks_committed_once() {
    let mut s = ScrollbackState::new();
    s.push(finalized("h1"));
    s.push(finalized("h2"));
    s.push(finalized("h3"));

    // Advances the frontier, marking the leading finalized run committed.
    let mut emitted = Vec::new();
    let n = commit_leading_run(&mut s, false, |_, i| {
        emitted.push(i);
        true
    });
    assert_eq!(n, 3);
    assert_eq!(emitted, vec![0, 1, 2]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 3);
    assert!((0..3).all(|i| minimal_api::is_committed(&s, s.get(i).unwrap())));

    // A second pass commits nothing (already-committed entries are skipped).
    let mut again = Vec::new();
    commit_leading_run(&mut s, false, |_, i| {
        again.push(i);
        true
    });
    assert!(again.is_empty());
}

#[test]
fn command_notice_keeps_compact_metadata_when_stamped_and_committed() {
    for (tone, expected) in [
        (NoticeTone::Success, DisplayMode::Collapsed),
        (NoticeTone::Error, DisplayMode::Collapsed),
    ] {
        let mut state = ScrollbackState::new();
        state.push_block(RenderBlock::terminal_notice(
            "command-result",
            tone,
            NoticeCategory::Command,
            "Goal command result",
            Some("Command: /goal clear\nReason and recovery".into()),
        ));
        stamp_live_tail_display_modes(&mut state, &default_appearance());
        assert_eq!(state.get(0).unwrap().display_mode(), expected);
        assert_eq!(commit_collect(&mut state), vec![0]);
        assert!(commit_collect(&mut state).is_empty());
        assert_eq!(state.get(0).unwrap().display_mode(), expected);
    }
}

#[test]
fn parent_receipt_commits_once_while_child_runs_and_keeps_details() {
    let receipt = || {
        RenderBlock::Notice(
            pager::scrollback::blocks::NoticeBlock::terminal(
                "parent-message:receipt-1",
                NoticeTone::Info,
                NoticeCategory::Coordination,
                "Received message from parent agent",
                Some("Source: parent agent\nMessage: 继续检查接收路径".into()),
            )
            .with_communication_preview("继续检查接收路径"),
        )
    };
    let mut state = ScrollbackState::new();
    let id = state.push_block(receipt());
    stamp_live_tail_display_modes(&mut state, &default_appearance());
    assert_eq!(commit_leading_run(&mut state, true, |_, _| true), 1);
    assert_eq!(state.push_block(receipt()), id);
    assert_eq!(commit_leading_run(&mut state, true, |_, _| true), 0);
    assert_eq!(state.len(), 1);
    let RenderBlock::Notice(notice) = &state.get(0).unwrap().block else {
        panic!()
    };
    assert!(notice.detail_text().contains("继续检查接收路径"));
}

#[test]
fn terminal_notice_commits_once_during_a_running_turn() {
    let mut state = ScrollbackState::new();
    state.push(ScrollbackEntry::new(RenderBlock::terminal_notice(
        "control:42",
        NoticeTone::Success,
        NoticeCategory::Control,
        "Model changed to provider/model",
        None,
    )));

    let mut emitted = Vec::new();
    assert_eq!(
        commit_leading_run(&mut state, true, |_, index| {
            emitted.push(index);
            true
        }),
        1,
        "terminal notices are immutable and may cross the native frontier immediately"
    );
    assert_eq!(emitted, vec![0]);

    assert_eq!(
        commit_leading_run(&mut state, true, |_, index| {
            emitted.push(index);
            true
        }),
        0,
        "a committed terminal notice must never be printed twice"
    );
    assert_eq!(emitted, vec![0]);
}

#[test]
fn compaction_result_replay_never_commits_a_second_native_row() {
    let mut state = ScrollbackState::new();
    let result = |after| {
        RenderBlock::session_event_with_id(
            pager::scrollback::blocks::SessionEvent::CompactionCompleted {
                tokens_before: 90_000,
                tokens_after: after,
                elapsed_ms: Some(500),
            },
            Some("compact-result".into()),
        )
    };
    state.push_block(result(20_000));
    assert_eq!(commit_collect(&mut state), vec![0]);
    state.push_block(result(21_000));
    assert!(commit_collect(&mut state).is_empty());
    assert_eq!(state.len(), 1);
}

#[test]
fn idle_turn_commits_past_stale_running_entry() {
    // Regression for the missing-edit/stuck-spinner bug: the agent tracker
    // can leave an entry's `is_running` flag set after the turn ends (e.g. a
    // thinking block whose finalize was missed at the thinking→tool
    // transition). While the turn runs, that entry correctly holds the
    // frontier; once the turn is idle the frontier must advance past it.
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    s.push(running("stale")); // stale is_running flag
    s.push(finalized("c"));

    // Running turn: blocked at the running entry.
    let mut seen = Vec::new();
    commit_leading_run(&mut s, true, |_, i| {
        seen.push(i);
        true
    });
    assert_eq!(seen, vec![0]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 1);

    // Idle turn: commit everything past the stale flag.
    let mut seen = Vec::new();
    commit_leading_run(&mut s, false, |_, i| {
        seen.push(i);
        true
    });
    assert_eq!(seen, vec![1, 2]);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 3);
}

#[test]
fn clear_resets_the_frontier() {
    let mut s = ScrollbackState::new();
    s.push(finalized("a"));
    commit_collect(&mut s);
    assert_eq!(minimal_api::commit_scan_cursor(&s), 1);

    s.clear();
    assert_eq!(minimal_api::commit_scan_cursor(&s), 0);
}

/// Height-exactness guard (design K5 / risk #1). `commit_active` reserves
/// exactly `desired_height(width)` rows via `insert_before`; if `render`
/// paints real content beyond that, those rows are silently clipped (lost)
/// from native scrollback. Render each block type into an over-tall buffer
/// and assert no non-space glyph lands past `desired_height`. (Background
/// fill of blank spaces past `h` is fine — only real content matters.)
fn assert_committed_fits(label: &str, block: RenderBlock, width: u16) {
    let mut entry = ScrollbackEntry::new(block);
    entry.set_display_mode(minimal_commit_display_mode(
        &entry.block,
        &default_appearance(),
    ));
    assert_committed_fits_entry(label, &entry, width);
}

/// [`assert_committed_fits`] for a caller-stamped display mode.
fn assert_committed_fits_entry(label: &str, entry: &ScrollbackEntry, width: u16) {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    let _theme_guard = pager::theme::cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let theme = Theme::current();
    let appearance = committed_appearance(&AppearanceConfig::default());

    let renderer = minimal_renderer(entry, &theme, appearance, test_cwd(), committed_frame());
    let h = renderer.desired_height(width);
    assert!(h > 0, "{label}@{width}: desired_height was 0");
    // The accent bar and background fill intentionally stretch to the given
    // area height (chrome, not content). Only the content columns
    // (x >= chrome_width) carry real text that `insert_before` would clip.
    let chrome = renderer.chrome_width();

    let extra = 8u16;
    let area = Rect::new(0, 0, width, h + extra);
    let mut buf = Buffer::empty(area);
    renderer.render(area, &mut buf);

    for y in h..(h + extra) {
        for x in chrome..width {
            let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
            assert!(
                sym.trim().is_empty(),
                "{label}@{width}: content {sym:?} painted at row {y} col {x}, past \
                 desired_height {h} — insert_before would clip it from scrollback"
            );
        }
    }
}

#[test]
fn committed_block_uses_owning_session_cwd_for_tool_paths() {
    use ratatui::buffer::Buffer;

    let _theme_guard = pager::theme::cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cwd = std::path::Path::new("/alternate/worktree");
    let mut entry =
        ScrollbackEntry::new(RenderBlock::edit("/alternate/worktree/src/main.rs", None));
    entry.set_display_mode(DisplayMode::Expanded);
    let theme = Theme::current();
    let appearance = committed_appearance(&AppearanceConfig::default());
    let renderer = minimal_renderer(&entry, &theme, appearance, cwd, committed_frame());
    let width = 80;
    let height = renderer.desired_height(width);
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    renderer.render(area, &mut buf);

    let mut text = String::new();
    for y in 0..height {
        for x in 0..width {
            text.push_str(buf[(x, y)].symbol());
        }
    }
    assert!(text.contains("src/main.rs"), "rendered text: {text:?}");
    assert!(
        !text.contains("/alternate/worktree"),
        "session prefix should be elided: {text:?}"
    );
}

#[test]
fn committed_skill_keeps_its_resource_and_outcome_on_a_narrow_terminal() {
    use pager::scrollback::blocks::tool::{OtherToolCallBlock, ToolCallBlock};
    use ratatui::buffer::Buffer;

    let _theme_guard = pager::theme::cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let skill = OtherToolCallBlock::new(
        "Skill: user:guide · references/共享/architecture/implementation/guidelines/check.md",
        "Failed · args: --invalid",
    )
    .with_error("Resource loads do not accept args");
    let mut entry = ScrollbackEntry::new(RenderBlock::ToolCall(ToolCallBlock::Skill(skill)));
    let appearance = default_appearance();
    let mode = minimal_commit_display_mode(&entry.block, &appearance);
    assert_eq!(mode, DisplayMode::Truncated);
    entry.set_display_mode(mode);
    let theme = Theme::current();
    let renderer = minimal_renderer(&entry, &theme, appearance, test_cwd(), committed_frame());
    for width in [0, 1, 64] {
        let area = Rect::new(0, 0, width, renderer.desired_height(width));
        let mut buffer = Buffer::empty(area);
        renderer.render(area, &mut buffer);
        if width == 64 {
            let rows: Vec<String> = (0..area.height)
                .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
                .collect();
            let header = rows.iter().find(|row| row.contains("user:guide")).unwrap();
            assert!(
                header.contains("check.md") && header.contains("Failed"),
                "{header}"
            );
            assert!(
                rows.iter()
                    .any(|row| row.contains("Resource loads do not accept args"))
            );
        }
    }
}

#[test]
fn committed_blocks_fit_desired_height() {
    // Thinking blocks render zero rows unless `show_thinking_blocks` is on.
    // The toggle is a thread-local, so pin it on here so the thinking
    // block's committed height is actually exercised.
    minimal_api::set_show_thinking_blocks(true);

    let long = "Hello there — this is a longer message that should wrap across \
                several lines at narrow widths to exercise the wrapping math, with \
                enough words to overflow eighty columns comfortably.";
    for width in [40u16, 80, 120] {
        assert_committed_fits("user_prompt", RenderBlock::user_prompt(long), width);
        assert_committed_fits(
            "agent_message",
            RenderBlock::agent_message(format!(
                "{long}\n\n- bullet one\n- bullet two\n\n```rust\nfn main() {{}}\n```"
            )),
            width,
        );
        assert_committed_fits("thinking", RenderBlock::thinking(long), width);
        assert_committed_fits(
            "execute",
            RenderBlock::execute_with_output(
                "cargo build --release",
                "line 1\nline 2\nline 3\nline 4\nline 5\nline 6",
                None::<String>,
            ),
            width,
        );
        assert_committed_fits("edit", RenderBlock::edit("src/main.rs", None), width);
        assert_committed_fits("read", RenderBlock::read("src/main.rs", None), width);
        assert_committed_fits(
            "list_dir",
            RenderBlock::list_dir_with_output("src", "a.rs\nb.rs\nc.rs"),
            width,
        );
        assert_committed_fits("search", RenderBlock::search("TODO", 0, vec![]), width);
        assert_committed_fits("system", RenderBlock::notice("Session restored"), width);
        assert_committed_fits("bg_task", RenderBlock::bg_task("sleep 30", "task-1"), width);
    }
}

/// Regression pinned: `md_style::to_anstyle` used to map `Color::Reset`
/// to a concrete ANSI-7 silver, washing out assistant/thinking markdown
/// body text on light terminals; `highlight_bash_command` leaked raw
/// syntect RGB.
#[test]
fn terminal_native_lock_paints_only_native_colors() {
    use pager::theme::cache as theme_cache;
    use ratatui::buffer::Buffer;

    let _guard = theme_cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    struct LockReset;
    impl Drop for LockReset {
        fn drop(&mut self) {
            pager::theme::cache::set_terminal_native_lock(false);
        }
    }
    let _reset = LockReset;
    theme_cache::set_terminal_native_lock(true);
    minimal_api::set_show_thinking_blocks(true);

    let md = "Intro paragraph with **bold**, _italic_, `inline code`, and a \
              [link](https://example.com).\n\n# Heading one\n\n## Heading two\n\n\
              - item one\n- item two\n\n> a quote\n\n```rust\nfn main() { println!(\"hi\"); }\n```";
    use similar::ChangeTag;
    let hunk = vec![
        pager::diff::DiffLine {
            text: "let x = 1;\n".into(),
            lo: 1,
            ln: 1,
            tag: ChangeTag::Equal,
        },
        pager::diff::DiffLine {
            text: "let y = 2;\n".into(),
            lo: 2,
            ln: 0,
            tag: ChangeTag::Delete,
        },
        pager::diff::DiffLine {
            text: "let y = 3;\n".into(),
            lo: 0,
            ln: 2,
            tag: ChangeTag::Insert,
        },
    ];
    let blocks = vec![
        ("agent_message", RenderBlock::agent_message(md)),
        (
            "thinking",
            RenderBlock::thinking("Weighing the *options* with `care`."),
        ),
        ("user_prompt", RenderBlock::user_prompt("run the tests")),
        (
            "edit",
            RenderBlock::edit_with_hunks("src/main.rs", vec![hunk]),
        ),
        (
            "execute",
            RenderBlock::execute_with_output("cargo build", "ok\n", None::<String>),
        ),
        ("system", RenderBlock::notice("Session restored")),
    ];

    for (label, block) in blocks {
        let mut entry = ScrollbackEntry::new(block);
        let theme = Theme::current();
        let appearance = committed_appearance(&AppearanceConfig::default());
        entry.set_display_mode(minimal_commit_display_mode(&entry.block, &appearance));
        let renderer = minimal_renderer(&entry, &theme, appearance, test_cwd(), committed_frame());

        let width = 100u16;
        let h = renderer.desired_height(width).max(1);
        let area = Rect::new(0, 0, width, h);
        let mut buf = Buffer::empty(area);
        renderer.render(area, &mut buf);

        for y in 0..h {
            for x in 0..width {
                let Some(cell) = buf.cell((x, y)) else {
                    continue;
                };
                for (which, c) in [("fg", cell.fg), ("bg", cell.bg)] {
                    assert!(
                        !matches!(c, Color::Rgb(..) | Color::Indexed(_)),
                        "{label}: non-native {which} {c:?} at ({x},{y}) under \
                         symbol {:?} — minimal must only use Reset / named \
                         ANSI-16 so the terminal palette controls rendering",
                        cell.symbol()
                    );
                }
            }
        }
    }
}

#[test]
fn large_commit_is_capped_with_footer() {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    let _theme_guard = pager::theme::cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let theme = Theme::current();
    let appearance = committed_appearance(&AppearanceConfig::default());
    // A tall block: a fenced code block keeps each line on its own row
    // (markdown would otherwise join soft-wrapped prose into one paragraph),
    // so the block is comfortably taller than the cap.
    let lines: Vec<String> = (0..60)
        .map(|i| format!("line {i:02} {}", "z".repeat(60)))
        .collect();
    let body = format!("```\n{}\n```", lines.join("\n"));
    let mut entry = ScrollbackEntry::new(RenderBlock::agent_message(body));
    entry.set_display_mode(minimal_commit_display_mode(&entry.block, &appearance));

    let width = 80u16;
    let renderer = minimal_renderer(&entry, &theme, appearance, test_cwd(), committed_frame());
    let full_h = renderer.desired_height(width);
    assert!(full_h > 12, "expected a tall block, got {full_h}");

    // Paint into a cap-height buffer (what `insert_committed` allocates).
    let cap = 12u16;
    let area = Rect::new(0, 0, width, cap);
    let mut buf = Buffer::empty(area);
    paint_committed(&mut buf, &renderer, width, full_h, theme.dim());

    // The final row is the overflow footer naming the hidden line count and
    // pointing at /transcript; the buffer is exactly `cap` rows (bounded).
    let last: String = (0..width)
        .filter_map(|x| buf.cell((x, cap - 1)).map(|c| c.symbol().to_string()))
        .collect();
    assert!(last.contains("more lines"), "footer row: {last:?}");
    assert!(last.contains("/transcript"), "footer row: {last:?}");
    assert!(
        last.trim_end().ends_with("view"),
        "clipped content leaked after footer: {last:?}"
    );
    // A hidden-line count is present (full_h minus the kept content rows).
    let hidden = full_h - (cap - 1);
    assert!(
        last.contains(&hidden.to_string()),
        "footer should name {hidden} hidden lines: {last:?}"
    );
}

#[test]
fn small_commit_is_not_capped() {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    let _theme_guard = pager::theme::cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let theme = Theme::current();
    let appearance = committed_appearance(&AppearanceConfig::default());
    let mut entry = ScrollbackEntry::new(RenderBlock::agent_message("one short line"));
    entry.set_display_mode(minimal_commit_display_mode(&entry.block, &appearance));

    let width = 80u16;
    let renderer = minimal_renderer(&entry, &theme, appearance, test_cwd(), committed_frame());
    let full_h = renderer.desired_height(width);

    // Buffer is exactly the block's height → no footer (uncapped path).
    let area = Rect::new(0, 0, width, full_h);
    let mut buf = Buffer::empty(area);
    paint_committed(&mut buf, &renderer, width, full_h, theme.dim());

    let mut all = String::new();
    for y in 0..full_h {
        for x in 0..width {
            all.push_str(buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" "));
        }
    }
    assert!(
        !all.contains("more lines"),
        "no footer when uncapped: {all:?}"
    );
}

#[test]
fn committed_edit_keeps_diff_line_backgrounds() {
    use pager::diff::DiffLine;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use similar::ChangeTag;

    let _theme_guard = pager::theme::cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let hunk = vec![
        DiffLine {
            text: "let x = 1;\n".into(),
            lo: 10,
            ln: 10,
            tag: ChangeTag::Equal,
        },
        DiffLine {
            text: "let y = 2;\n".into(),
            lo: 11,
            ln: 0,
            tag: ChangeTag::Delete,
        },
        DiffLine {
            text: "let y = 3;\n".into(),
            lo: 0,
            ln: 11,
            tag: ChangeTag::Insert,
        },
        DiffLine {
            text: "let z = 4;\n".into(),
            lo: 12,
            ln: 12,
            tag: ChangeTag::Equal,
        },
    ];
    let block = RenderBlock::edit_with_hunks("src/main.rs", vec![hunk]);
    let mut entry = ScrollbackEntry::new(block);
    let theme = Theme::current();
    let appearance = committed_appearance(&AppearanceConfig::default());
    entry.set_display_mode(minimal_commit_display_mode(&entry.block, &appearance));
    let renderer = minimal_renderer(&entry, &theme, appearance, test_cwd(), committed_frame());

    let width = 80u16;
    let h = renderer.desired_height(width);
    let area = Rect::new(0, 0, width, h);
    let mut buf = Buffer::empty(area);
    renderer.render(area, &mut buf);

    // The committed edit uses a flat background (terminal transparency), but
    // must still paint the per-line diff backgrounds — otherwise an added /
    // removed line is indistinguishable from context.
    let mut saw_insert = false;
    let mut saw_delete = false;
    for y in 0..h {
        for x in 0..width {
            if let Some(cell) = buf.cell((x, y)) {
                saw_insert |= cell.bg == theme.diff_insert_bg;
                saw_delete |= cell.bg == theme.diff_delete_bg;
            }
        }
    }
    assert!(
        saw_insert,
        "committed edit lost the insert (green) diff background"
    );
    assert!(
        saw_delete,
        "committed edit lost the delete (red) diff background"
    );
}

/// Asserted through `chrome_width` because that is what both `desired_height`
/// and `render` subtract from the wrap width — one column is the whole cost of
/// the rail, which is why restoring it is height-safe (K5).
#[test]
fn only_thinking_spends_the_accent_column() {
    let _theme_guard = pager::theme::cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let theme = Theme::current();
    let appearance = committed_appearance(&AppearanceConfig::default());
    let chrome = |entry: &ScrollbackEntry| {
        minimal_renderer(
            entry,
            &theme,
            appearance.clone(),
            test_cwd(),
            committed_frame(),
        )
        .chrome_width()
    };

    assert_eq!(
        chrome(&ScrollbackEntry::new(RenderBlock::thinking("reasoning"))),
        1,
        "reasoning reserves the 1-col accent gutter"
    );

    for block in [
        RenderBlock::agent_message("answer"),
        RenderBlock::user_prompt("ask"),
        RenderBlock::execute("ls"),
        RenderBlock::read("src/lib.rs", None),
        RenderBlock::edit("src/main.rs", None),
        RenderBlock::notice("Session restored"),
    ] {
        let entry = ScrollbackEntry::new(block);
        assert_eq!(
            chrome(&entry),
            0,
            "only reasoning may spend the accent column: {:?}",
            entry.block
        );
    }

    // A column is reserved only where the block actually paints one. Reserving
    // without painting leaves the content indented over a blank gutter — which
    // is what a collapsed reasoning header did while `hide_accent` keyed off
    // the block type alone.
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    let rail = pager::glyphs::accent_bar();
    minimal_api::set_show_thinking_blocks(true);
    for mode in [
        DisplayMode::Collapsed,
        DisplayMode::Truncated,
        DisplayMode::Expanded,
    ] {
        let mut entry = ScrollbackEntry::new(RenderBlock::thinking(
            "reasoning long enough to wrap over a couple of rows at sixty columns",
        ));
        entry.set_display_mode(mode);

        let renderer = minimal_renderer(
            &entry,
            &theme,
            appearance.clone(),
            test_cwd(),
            committed_frame(),
        );
        let reserved = renderer.chrome_width();
        let h = renderer.desired_height(60);
        let area = Rect::new(0, 0, 60, h);
        let mut buf = Buffer::empty(area);
        renderer.render(area, &mut buf);
        let painted = buf.cell((0, 0)).expect("first cell").symbol() == rail;

        assert_eq!(
            reserved == 1,
            painted,
            "{mode:?}: reserved a column={} but painted the rail={painted} — a \
             reserved-but-unpainted column is a blank indent",
            reserved == 1,
        );
    }
}

#[test]
fn committed_thinking_paints_a_dim_rail_in_column_zero() {
    use pager::theme::cache as theme_cache;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::Modifier;

    let _guard = theme_cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    struct LockReset;
    impl Drop for LockReset {
        fn drop(&mut self) {
            pager::theme::cache::set_terminal_native_lock(false);
        }
    }
    let _reset = LockReset;
    theme_cache::set_terminal_native_lock(true);
    minimal_api::set_show_thinking_blocks(true);

    let theme = Theme::current();
    let appearance = committed_appearance(&AppearanceConfig::default());
    let mut entry = ScrollbackEntry::new(RenderBlock::thinking(
        "a reasoning body long enough to wrap over several rows at this width",
    ));
    entry.set_display_mode(minimal_commit_display_mode(&entry.block, &appearance));

    let width = 40u16;
    let renderer = minimal_renderer(
        &entry,
        &theme,
        appearance.clone(),
        test_cwd(),
        committed_frame(),
    );
    let h = renderer.desired_height(width);
    assert!(h > 1, "expected a multi-row reasoning block, got {h}");
    let area = Rect::new(0, 0, width, h);
    let mut buf = Buffer::empty(area);
    renderer.render(area, &mut buf);

    let rail = pager::glyphs::accent_bar();
    for y in 0..h {
        let cell = buf.cell((0, y)).expect("accent cell");
        assert_eq!(cell.symbol(), rail, "row {y} lost the rail");
        assert!(
            cell.modifier.contains(Modifier::DIM),
            "row {y}: rail must be dim, got {:?}",
            cell.modifier
        );
    }

    let answer = ScrollbackEntry::new(RenderBlock::agent_message("the answer"));
    let renderer = minimal_renderer(&answer, &theme, appearance, test_cwd(), committed_frame());
    let area = Rect::new(0, 0, width, renderer.desired_height(width).max(1));
    let mut buf = Buffer::empty(area);
    renderer.render(area, &mut buf);
    assert_ne!(
        buf.cell((0, 0)).expect("first cell").symbol(),
        rail,
        "assistant output must not wear a rail"
    );
}

#[test]
fn commit_display_mode_policy() {
    assert_eq!(
        minimal_commit_display_mode(&RenderBlock::thinking("reasoning"), &default_appearance()),
        DisplayMode::Expanded
    );
    assert_eq!(
        minimal_commit_display_mode(&RenderBlock::edit("file.rs", None), &default_appearance()),
        DisplayMode::Expanded
    );
    assert_eq!(
        minimal_commit_display_mode(&RenderBlock::execute("ls"), &default_appearance()),
        DisplayMode::Truncated
    );
    assert_eq!(
        minimal_commit_display_mode(&RenderBlock::agent_message("hi"), &default_appearance()),
        DisplayMode::Expanded
    );
}

#[test]
fn commit_display_mode_lookups_collapse_on_success_only() {
    use pager::scrollback::blocks::{ListDirToolCallBlock, ReadToolCallBlock, SearchToolCallBlock};

    assert_eq!(
        minimal_commit_display_mode(
            &RenderBlock::search("pat", 3, vec![]),
            &default_appearance()
        ),
        DisplayMode::Collapsed
    );
    assert_eq!(
        minimal_commit_display_mode(
            &RenderBlock::read("src/lib.rs", None),
            &default_appearance()
        ),
        DisplayMode::Collapsed
    );
    assert_eq!(
        minimal_commit_display_mode(
            &RenderBlock::list_dir_with_output("src", "a.rs\nb.rs"),
            &default_appearance()
        ),
        DisplayMode::Collapsed
    );

    for failed in [
        RenderBlock::ToolCall(ToolCallBlock::Search(
            SearchToolCallBlock::new("pat").with_error("regex parse error"),
        )),
        RenderBlock::ToolCall(ToolCallBlock::Read(
            ReadToolCallBlock::new("gone.rs").with_error("file not found"),
        )),
        RenderBlock::ToolCall(ToolCallBlock::ListDir(
            ListDirToolCallBlock::new("gone/").with_error("no such directory"),
        )),
    ] {
        assert_eq!(
            minimal_commit_display_mode(&failed, &default_appearance()),
            DisplayMode::Truncated,
            "failed lookup must stay truncated: {failed:?}"
        );
    }
}

#[test]
fn collapse_thinking_toggle_flips_only_reasoning() {
    assert_eq!(
        minimal_commit_display_mode(&RenderBlock::thinking("reasoning"), &default_appearance()),
        DisplayMode::Expanded,
        "default (K9): reasoning commits in full"
    );
    assert_eq!(
        minimal_commit_display_mode(&RenderBlock::thinking("reasoning"), &collapsed_appearance()),
        DisplayMode::Collapsed
    );

    // Everything else is unaffected by the toggle.
    for block in [
        RenderBlock::agent_message("hi"),
        RenderBlock::edit("file.rs", None),
        RenderBlock::execute("ls"),
        RenderBlock::read("src/lib.rs", None),
    ] {
        assert_eq!(
            minimal_commit_display_mode(&block, &collapsed_appearance()),
            minimal_commit_display_mode(&block, &default_appearance()),
            "the toggle must only touch reasoning: {block:?}"
        );
    }
}

#[test]
fn collapsed_thinking_commit_is_one_advertised_row() {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    let _theme_guard = pager::theme::cache::test_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    minimal_api::set_show_thinking_blocks(true);
    let theme = Theme::current();
    let appearance = committed_appearance(&AppearanceConfig::default());

    let mut entry = ScrollbackEntry::new(RenderBlock::thinking(
        "a long reasoning body that would otherwise occupy many rows in the transcript",
    ));
    entry.set_display_mode(minimal_commit_display_mode(
        &entry.block,
        &collapsed_appearance(),
    ));
    assert_eq!(entry.display_mode(), DisplayMode::Collapsed);
    // The mode `commit_active` records for the Ctrl+E ring.
    assert!(matches!(
        entry.display_mode(),
        DisplayMode::Collapsed | DisplayMode::Truncated
    ));

    for width in [40u16, 80, 120] {
        let renderer = minimal_renderer(
            &entry,
            &theme,
            appearance.clone(),
            test_cwd(),
            committed_frame(),
        );
        let h = renderer.desired_height(width);
        assert_eq!(h, 1, "collapsed reasoning is one row @{width}");
        let area = Rect::new(0, 0, width, h);
        let mut buf = Buffer::empty(area);
        renderer.render(area, &mut buf);
        let row: String = (0..width)
            .filter_map(|x| buf.cell((x, 0)).map(|c| c.symbol().to_string()))
            .collect();
        assert!(row.contains("Thought"), "@{width}: {row:?}");
        assert!(
            row.contains("ctrl+e to expand"),
            "@{width}: the only way into a print-once folded block must be \
             advertised: {row:?}"
        );
    }

    // Too narrow for the hint: the header still wins, still one row.
    let renderer = minimal_renderer(&entry, &theme, appearance, test_cwd(), committed_frame());
    assert_eq!(renderer.desired_height(16), 1);
}

/// K5 guard: reasoning committed collapsed must still fit its reserved
/// `insert_before` height.
#[test]
fn collapsed_thinking_commit_fits_desired_height() {
    minimal_api::set_show_thinking_blocks(true);
    let long = "Reasoning that is long enough to wrap several times at forty \
                columns, with a `code span` and **emphasis** to exercise the \
                markdown spans under the dim+italic patch.";
    for width in [40u16, 80, 120] {
        let mut entry = ScrollbackEntry::new(RenderBlock::thinking(long));
        entry.set_display_mode(minimal_commit_display_mode(
            &entry.block,
            &collapsed_appearance(),
        ));
        assert_committed_fits_entry("thinking_collapsed", &entry, width);
    }
}
