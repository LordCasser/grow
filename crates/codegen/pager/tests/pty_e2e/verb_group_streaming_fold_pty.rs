// Per-test-case module for the `pty_e2e` integration test crate.
#[allow(unused_imports)]
use super::common::*;

const DONE_SENTINEL: &str = "VERB_GROUP_STREAM_DONE";

/// PTY: verb-group folding happens IN PLACE while the run is still streaming.
/// Under Solaris `WatchStream` causal-barrier delta delivery, holding each
/// scripted SSE step open long enough verifies that the first read keeps its
/// own specific action row, then the growing run folds in place to
/// "Reading 2 files"/"Read 2 files" while the third turn is still in flight,
/// before settling on "Read 3 files".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "PTY e2e; run the owning pty_e2e_* Cargo test with --ignored (see Cargo.toml)"]
async fn verb_group_streaming_fold_pty() {
    let content = ContentController::start().await.expect("start content");
    seed_ui_config(&content, "group_tool_verbs = true");

    let mut paths = Vec::new();
    for name in ["s1.txt", "s2.txt", "s3.txt"] {
        let path = content.home().join(name);
        std::fs::write(&path, "hello verb group\n").expect("write fixture file");
        paths.push(dunce::canonicalize(&path).unwrap_or(path));
    }
    let _tool_turns: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| {
            expect_tool_turn(
                &content,
                &format!("call_s{i}"),
                "read_file",
                json!({ "target_file": p.to_string_lossy() }).to_string(),
            )
        })
        .collect();
    content.set_response(DONE_SENTINEL);
    // Hold each scripted SSE chunk open (650ms/event) so Solaris WatchStream
    // flushes each completed tool step across distinct PTY render frames.
    content.set_chunk_delay(Some(Duration::from_millis(650)));

    let binary = pager_binary().expect("resolve pager binary");
    let mut harness =
        PtyHarness::spawn_with_content(&binary, DEFAULT_ROWS, DEFAULT_COLS, &content, &[])
            .expect("spawn pager");

    harness
        .wait_for_text(WELCOME_SCREEN_SENTINEL, WELCOME_TIMEOUT)
        .expect("welcome");
    harness
        .inject_keys(format!("{PROMPT}\r").as_bytes())
        .expect("submit prompt");

    let deadline = Instant::now() + Duration::from_secs(90);
    let mut saw_first_read = false;
    let mut saw_midflight = false;
    while Instant::now() < deadline {
        harness.update(Duration::from_millis(25));
        let s = harness.screen_contents();
        if s.contains("Read s1.txt")
            && !s.contains("2 files")
            && !s.contains("3 files")
            && !s.contains(DONE_SENTINEL)
        {
            saw_first_read = true;
        }
        if (s.contains("Reading 2 files") || s.contains("Read 2 files"))
            && !s.contains("3 files")
            && !s.contains(DONE_SENTINEL)
        {
            saw_midflight = true;
            break;
        }
        if s.contains(DONE_SENTINEL) {
            break;
        }
    }
    content.set_chunk_delay(None);
    assert!(
        saw_first_read,
        "the first read must keep its own specific action row before the second folds the run\nscreen:\n{}",
        harness.screen_contents()
    );
    assert!(
        saw_midflight,
        "fold header must exist while the run is still in flight\nscreen:\n{}",
        harness.screen_contents()
    );

    harness
        .wait_for_text(DONE_SENTINEL, Duration::from_secs(60))
        .unwrap_or_else(|_| {
            panic!(
                "expected settled transcript; got:\n{}",
                harness.screen_contents()
            )
        });
    harness
        .wait_for_text("Read 3 files", Duration::from_secs(20))
        .unwrap_or_else(|_| {
            panic!(
                "final past-tense header missing; got:\n{}",
                harness.screen_contents()
            )
        });
    assert!(
        !harness.contains_text("panicked"),
        "pager panicked\nscreen:\n{}",
        harness.screen_contents()
    );

    harness.quit().expect("clean quit");
}
