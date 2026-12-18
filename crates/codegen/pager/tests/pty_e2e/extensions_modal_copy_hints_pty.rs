// Per-test-case module for the `pty_e2e` integration test crate.
//
// Skills-tab footer shows contextual Space enable/disable (not "toggle")
// across enabled, disabled, and empty-selection states.
#[allow(unused_imports)]
use super::common::*;

const ENABLED_SKILL: &str = "copy-enabled";
const DISABLED_SKILL: &str = "copy-disabled";

fn seed_skills_for_copy_hints(content: &ContentController) {
    let grow_home = content.home().join(".grow");
    let skills_dir = grow_home.join("skills");
    for name in [ENABLED_SKILL, DISABLED_SKILL] {
        let dir = skills_dir.join(name);
        std::fs::create_dir_all(&dir).expect("create skill dir");
        std::fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: extensions modal copy fixture\n---\nFixture body for {name}.\n"
            ),
        )
        .expect("write SKILL.md");
    }
    let config = format!("[skills]\ndisabled = [\"{DISABLED_SKILL}\"]\n");
    content
        .append_config(&config)
        .expect("append skills config");
}

fn dump_screen(label: &str, harness: &PtyHarness) {
    let screen = harness.screen_contents();
    eprintln!(
        "\n========== PTY CAPTURE: {label} ==========\n{screen}\n========== END: {label} ==========\n"
    );
}

/// True when the screen shows the Space footer verb we asked for.
///
/// Important: `space enable` is a substring of the fallback
/// `space enable/disable`, so a naive `contains("space enable")` would
/// pass while the contextual hint is still the combined form.
fn screen_has_space_verb(screen: &str, verb: &str) -> bool {
    match verb {
        "enable/disable" => screen.contains("space enable/disable"),
        "enable" => screen.contains("space enable") && !screen.contains("space enable/disable"),
        "disable" => screen.contains("space disable"),
        _ => screen.contains(&format!("space {verb}")),
    }
}

fn wait_for_space_verb(harness: &mut PtyHarness, verb: &str) {
    let needle = format!("space {verb}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if screen_has_space_verb(&harness.screen_contents(), verb) {
            return;
        }
        harness.update(Duration::from_millis(150));
    }
    dump_screen(&format!("missing {needle}"), harness);
    panic!("expected footer hint `{needle}` (not a fallback false-positive)");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "PTY e2e; run the owning pty_e2e_* Cargo test with --ignored (see Cargo.toml)"]
async fn extensions_modal_copy_hints_pty() {
    let content = ContentController::start().await.expect("start content");
    seed_skills_for_copy_hints(&content);

    let binary = pager_binary().expect("resolve pager binary");
    let mut harness =
        PtyHarness::spawn_with_content(&binary, DEFAULT_ROWS, DEFAULT_COLS, &content, &[])
            .expect("spawn pager");

    harness
        .wait_for_text(WELCOME_SCREEN_SENTINEL, WELCOME_TIMEOUT)
        .expect("welcome text");

    harness.inject_keys(b"/skills\r").expect("submit /skills");
    harness
        .wait_for_text("Skills", Duration::from_secs(15))
        .expect("extensions modal Skills tab chrome");
    harness
        .wait_for_text(ENABLED_SKILL, Duration::from_secs(20))
        .expect("enabled skill row");
    harness
        .wait_for_text(DISABLED_SKILL, Duration::from_secs(10))
        .expect("disabled skill row");

    assert!(
        !harness.contains_text("space toggle"),
        "Skills tab must not show legacy `space toggle`\nscreen:\n{}",
        harness.screen_contents()
    );

    harness.inject_keys(b"/").expect("start search");
    harness.update(Duration::from_millis(200));
    for ch in DISABLED_SKILL.bytes() {
        harness
            .inject_keys(std::slice::from_ref(&ch))
            .expect("type filter char");
        harness.update(Duration::from_millis(30));
    }
    harness.update(Duration::from_millis(300));
    harness.inject_keys(b"\r").expect("commit search");
    harness.update(Duration::from_millis(400));
    wait_for_space_verb(&mut harness, "enable");
    dump_screen("skills-tab disabled selected → space enable", &harness);

    harness.inject_keys(b"/").expect("start search again");
    harness.update(Duration::from_millis(200));
    harness.inject_keys(b"\x15").expect("Ctrl+U clear query");
    harness.update(Duration::from_millis(100));
    for ch in ENABLED_SKILL.bytes() {
        harness
            .inject_keys(std::slice::from_ref(&ch))
            .expect("type filter char");
        harness.update(Duration::from_millis(30));
    }
    harness.update(Duration::from_millis(300));
    harness.inject_keys(b"\r").expect("commit search enabled");
    harness.update(Duration::from_millis(400));
    wait_for_space_verb(&mut harness, "disable");
    dump_screen("skills-tab enabled selected → space disable", &harness);

    harness.inject_keys(b"/").expect("start search empty");
    harness.update(Duration::from_millis(200));
    harness.inject_keys(b"\x15").expect("Ctrl+U clear");
    for ch in b"zzz-no-such-skill" {
        harness
            .inject_keys(std::slice::from_ref(ch))
            .expect("type no-match filter");
        harness.update(Duration::from_millis(30));
    }
    harness.update(Duration::from_millis(300));
    harness.inject_keys(b"\r").expect("commit empty search");
    harness.update(Duration::from_millis(400));
    wait_for_space_verb(&mut harness, "enable/disable");
    dump_screen(
        "skills-tab no matching selection → space enable/disable",
        &harness,
    );

    assert!(
        !harness.contains_text("panicked"),
        "pager panicked\nscreen:\n{}",
        harness.screen_contents()
    );

    harness.quit().expect("clean quit");
}
