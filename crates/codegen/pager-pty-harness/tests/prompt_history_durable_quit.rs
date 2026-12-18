//! E2E: an accepted prompt is durably recorded in the Solaris session journal
//! (`$GROW_HOME/state/sessions/<sid>/journal.jsonl`) and survives quitting the
//! TUI — via a fast double Ctrl+D quit (recalled after a `--continue` resume)
//! and via a real OS SIGINT routed through the same graceful quit.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use pager_pty_harness::{ContentController, PtyExitPoll, PtyHarness, keys, pager_binary};

const ROWS: u16 = 50;
const COLS: u16 = 120;
const CANARY: &str = "REGRESSIONCANARY42";
#[cfg(unix)]
const SIGINT_CANARY: &str = "SIGINTCANARY7";
const ACK: &str = "ACKSENTINEL";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore] // opt-in: spawns the real pager binary in a PTY (CI runs with --ignored)
async fn prompt_history_durable_after_double_ctrl_d_and_recallable_on_resume() {
    run().await.expect("journal prompt durable-quit e2e");
}

/// A real OS SIGINT (not an injected Ctrl+C key byte) must route through the
/// same graceful quit: the prompt stays durable and the process exits 0.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore] // opt-in: spawns the real pager binary in a PTY (CI runs with --ignored)
async fn prompt_history_durable_after_real_sigint_graceful_quit() {
    run_sigint().await.expect("sigint graceful-quit e2e");
}

async fn run() -> Result<()> {
    let content = ContentController::start()
        .await
        .context("start mock server")?;
    content.set_response(format!("{ACK} acknowledged."));

    let project = tempfile::tempdir().context("project dir")?;
    std::fs::create_dir_all(project.path().join(".git")).context("create .git")?;

    let binary = pager_binary().context("resolve pager binary")?;

    let mut first = submit_and_settle(&binary, &content, project.path(), CANARY)
        .context("submit canary in first pager")?;

    let pre = first.raw_output().len();
    first.inject_keys(b"\x04").context("ctrl-d arm")?;
    first.update(Duration::from_millis(250));
    first.inject_keys(b"\x04").context("ctrl-d confirm")?;

    first.update(Duration::from_secs(10));

    let exit = first
        .wait_exit_code(Duration::from_secs(10))
        .context("wait for double-Ctrl+D exit")?;
    assert_eq!(
        exit,
        PtyExitPoll::Exited(0),
        "double Ctrl+D should exit via the graceful quit (exit 0), got {exit:?}"
    );
    assert!(
        terminal_restored(&first, pre),
        "terminal not restored (no show-cursor after quit) on the double-Ctrl+D path"
    );
    drop(first);

    assert_prompt_durable(content.home(), CANARY)?;

    let mut resumed = PtyHarness::spawn_with_content_in_dir(
        &binary,
        ROWS,
        COLS,
        &content,
        &["--continue"],
        Some(project.path()),
    )
    .context("spawn resumed pager")?;
    resumed
        .wait_for_text(CANARY, Duration::from_secs(20))
        .context("resumed session replayed the prior prompt")?;
    assert!(
        !resumed.contains_text("panicked"),
        "pager panicked on resume:\n{}",
        resumed.screen_contents()
    );

    resumed.inject_keys(keys::UP).context("press Up")?;
    resumed.update(Duration::from_millis(500));
    assert!(
        resumed.contains_text(CANARY),
        "canary not reachable after Up:\n{}",
        resumed.screen_contents()
    );
    assert!(
        !resumed.contains_text("panicked"),
        "pager panicked after Up:\n{}",
        resumed.screen_contents()
    );

    resumed.quit().context("quit resumed pager")?;
    Ok(())
}

#[cfg(unix)]
async fn run_sigint() -> Result<()> {
    let content = ContentController::start()
        .await
        .context("start mock server")?;
    content.set_response(format!("{ACK} acknowledged."));

    let project = tempfile::tempdir().context("project dir")?;
    std::fs::create_dir_all(project.path().join(".git")).context("create .git")?;

    let binary = pager_binary().context("resolve pager binary")?;

    let mut first = submit_and_settle(&binary, &content, project.path(), SIGINT_CANARY)
        .context("submit canary before SIGINT")?;

    let pre = first.raw_output().len();
    first.send_signal(libc::SIGINT).context("send SIGINT")?;

    first.update(Duration::from_secs(10));

    let exit = first
        .wait_exit_code(Duration::from_secs(10))
        .context("wait for SIGINT exit")?;
    assert_eq!(
        exit,
        PtyExitPoll::Exited(0),
        "real SIGINT should route through the graceful quit (exit 0), got {exit:?}"
    );
    assert!(
        terminal_restored(&first, pre),
        "terminal not restored (no show-cursor after SIGINT) on the SIGINT path"
    );
    drop(first);

    assert_prompt_durable(content.home(), SIGINT_CANARY)?;
    Ok(())
}

fn submit_and_settle(
    binary: &Path,
    content: &ContentController,
    project: &Path,
    canary: &str,
) -> Result<PtyHarness> {
    let mut pager =
        PtyHarness::spawn_with_content_in_dir(binary, ROWS, COLS, content, &[], Some(project))
            .context("spawn pager")?;
    pager
        .wait_for_text("Quit", Duration::from_secs(20))
        .context("welcome screen")?;
    pager
        .inject_keys(canary.as_bytes())
        .context("type canary")?;
    pager.inject_keys(keys::ENTER).context("submit prompt")?;
    pager
        .wait_for_text(ACK, Duration::from_secs(30))
        .context("turn response rendered")?;
    pager.update(Duration::from_millis(1000));
    Ok(pager)
}

fn terminal_restored(h: &PtyHarness, since: usize) -> bool {
    const SHOW_CURSOR: &[u8] = b"\x1b[?25h";
    let raw = h.raw_output();
    raw[since.min(raw.len())..]
        .windows(SHOW_CURSOR.len())
        .any(|w| w == SHOW_CURSOR)
}

/// Assert the Solaris session journal (`$GROW_HOME/state/sessions/<sid>/journal.jsonl`)
/// durably recorded the user prompt turn.
fn assert_prompt_durable(home: &Path, canary: &str) -> Result<()> {
    let root = home.join(".grow").join("state").join("sessions");
    let journals = collect_named_files(&root, "journal.jsonl")?;
    for journal in &journals {
        let body = std::fs::read_to_string(journal)
            .with_context(|| format!("read {}", journal.display()))?;
        let found = body.lines().any(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .is_some_and(|v| line.contains(canary) && v.is_object())
        });
        if found {
            eprintln!("[e2e] canonical prompt turn @ {}", journal.display());
            return Ok(());
        }
    }
    bail!(
        "no durable journal entry for {canary:?} under {}; journals={journals:?}",
        root.display()
    )
}

fn collect_named_files(root: &Path, name: &str) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else if path.file_name().and_then(|file| file.to_str()) == Some(name) {
                found.push(path);
            }
        }
    }
    Ok(found)
}
