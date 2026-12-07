use std::path::PathBuf;

use grow_runtime::storage::GrowSessionMeta;

use super::*;

fn entry(id: &str, title: Option<&str>, manual: bool) -> SessionListEntry {
    let mut meta = GrowSessionMeta::new(id, Path::new("/ws"));
    meta.manual_title = manual;
    if manual {
        meta.title = title.map(str::to_string);
    } else {
        meta.last_prompt = title.map(str::to_string);
    }
    meta.model = Some("grow-build".to_string());
    meta.created_at_ms = 1_700_000_000_000;
    meta.updated_at_ms = 1_700_000_000_000;
    SessionListEntry {
        meta,
        volume_dir: PathBuf::from(format!("/ws/state/sessions/{id}")),
    }
}

fn id_of(s: Option<&SessionListEntry>) -> String {
    s.expect("expected a selected session").meta.id.clone()
}

#[test]
fn blank_or_unmatched_arg_selects_none() {
    let s = [entry("a", Some("Fix Login"), false)];
    assert!(select_by_title("nope", &s).unwrap().is_none());
    assert!(select_by_title("   ", &s).unwrap().is_none());
}

#[test]
fn single_match_is_case_insensitive_and_trimmed() {
    let s = [
        entry("a", Some("Fix Login Bug"), false),
        entry("b", Some("Other"), false),
    ];
    assert_eq!(id_of(select_by_title("  FIX login bug ", &s).unwrap()), "a");
}

#[test]
fn non_ascii_case_matching_contract() {
    let s = [entry("a", Some("Café Löschen"), false)];
    assert_eq!(id_of(select_by_title("CAFÉ LÖSCHEN", &s).unwrap()), "a");
    let sharp = [entry("b", Some("straße"), false)];
    assert!(select_by_title("STRASSE", &sharp).unwrap().is_none());
}

#[test]
fn duplicate_auto_titles_error_lists_ids_with_escaped_titles() {
    let s = [
        entry("id-a", Some("Dup\nTitle"), false),
        entry("id-b", Some("Dup\nTitle"), false),
    ];
    let msg = select_by_title("dup\ntitle", &s).unwrap_err().to_string();
    assert!(
        msg.contains("id-a") && msg.contains("id-b"),
        "both ids must be listed: {msg}"
    );
    assert!(
        msg.contains("Dup\\nTitle"),
        "titles must be Debug-escaped: {msg}"
    );
}

#[test]
fn sole_manual_rename_wins_among_duplicates() {
    let s = [
        entry("auto1", Some("Dup"), false),
        entry("man1", Some("Dup"), true),
        entry("auto2", Some("Dup"), false),
    ];
    assert_eq!(id_of(select_by_title("dup", &s).unwrap()), "man1");
}

#[test]
fn two_manual_renames_stay_ambiguous() {
    let s = [
        entry("man1", Some("Dup"), true),
        entry("man2", Some("Dup"), true),
    ];
    let msg = select_by_title("Dup", &s).unwrap_err().to_string();
    assert!(
        msg.contains("man1") && msg.contains("man2"),
        "both manual ids must be listed: {msg}"
    );
}

#[test]
fn uuid_shaped_arg_never_matches_titles() {
    let uuid = "12345678-1234-1234-1234-123456789abc";
    let s = [entry("a", Some(uuid), true)];
    assert!(select_by_title(uuid, &s).unwrap().is_none());
}

#[test]
fn title_miss_hint_escapes_arg_and_suggests_search() {
    let hint = title_miss_hint("evil\ntitle");
    assert!(hint.contains("evil\\ntitle"), "arg must be escaped: {hint}");
    assert!(
        hint.contains("grow sessions search"),
        "missing hint: {hint}"
    );
}

async fn create_persisted_session(
    grow_home: &Path,
    id: &str,
    cwd: &Path,
    title: Option<&str>,
    manual_title: bool,
    sandbox_profile: Option<&str>,
) {
    let srv = grow_runtime::storage::open_maintenance_server(grow_home).unwrap();
    let mut meta = GrowSessionMeta::new(id, cwd);
    meta.title = title.map(str::to_owned);
    meta.manual_title = manual_title;
    meta.sandbox_profile = sandbox_profile.map(str::to_owned);
    let mut opts = solaris_agent::CreateSessionOptions::new("maintenance");
    opts.session_id = Some(id.to_owned());
    opts.metadata = Some(meta.to_metadata_value());
    let sess = srv.create_session(opts).await.unwrap();
    sess.close().await;
    srv.close().await;
}

#[tokio::test]
async fn presandbox_title_lookup_stays_strictly_within_current_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let wt_a = tmp.path().join("wt-a");
    let wt_b = tmp.path().join("wt-b");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_b).unwrap();

    create_persisted_session(
        &home,
        "11111111-1111-4111-8111-111111111111",
        &wt_a,
        Some("Worker A Task"),
        true,
        Some("workspace"),
    )
    .await;

    // In worktree B, a title that exists only in worktree A MUST NOT resolve.
    let miss = presandbox_resume_target_in(&home, "Worker A Task", wt_b.to_str()).unwrap();
    assert_eq!(miss, PinnedResumeTarget::Unresolved);

    // In worktree A, the same title resolves (case-insensitively) and captures sandbox profile.
    let hit = presandbox_resume_target_in(&home, "  worker a task ", wt_a.to_str()).unwrap();
    assert_eq!(
        hit,
        PinnedResumeTarget::Title {
            id: "11111111-1111-4111-8111-111111111111".to_owned(),
            sandbox_profile: Some("workspace".to_owned()),
        }
    );

    // When both worktree A and worktree B have the same title, querying from B pins B's session.
    create_persisted_session(
        &home,
        "22222222-2222-4222-8222-222222222222",
        &wt_b,
        Some("Worker A Task"),
        false,
        None,
    )
    .await;
    let hit_b = presandbox_resume_target_in(&home, "Worker A Task", wt_b.to_str()).unwrap();
    assert_eq!(
        hit_b,
        PinnedResumeTarget::Title {
            id: "22222222-2222-4222-8222-222222222222".to_owned(),
            sandbox_profile: None,
        }
    );
}

#[tokio::test]
async fn single_read_id_lookup_distinguishes_in_cwd_and_other_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let wt_a = tmp.path().join("wt-a");
    let wt_b = tmp.path().join("wt-b");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_b).unwrap();

    create_persisted_session(&home, "legacy-id-a", &wt_a, Some("Task A"), true, None).await;

    assert!(matches!(
        resolve_local_session_by_id_in(&home, "legacy-id-a", wt_a.to_str().unwrap()),
        Some(LocalSessionIdMatch::InCwd(meta)) if meta.id == "legacy-id-a"
    ));
    assert!(matches!(
        resolve_local_session_by_id_in(&home, "legacy-id-a", wt_b.to_str().unwrap()),
        Some(LocalSessionIdMatch::OtherCwd(meta)) if meta.id == "legacy-id-a"
    ));
    assert_eq!(
        presandbox_resume_target_in(&home, "legacy-id-a", wt_b.to_str()).unwrap(),
        PinnedResumeTarget::Id("legacy-id-a".to_owned())
    );
}

#[test]
fn goal_only_session_matches_by_title() {
    let mut meta = GrowSessionMeta::new("goal-id", Path::new("/ws"));
    meta.goal_state = Some(grow_runtime::GoalState::new(
        "Advance OpenSpec verification",
        None,
    ));
    let s = [SessionListEntry {
        meta,
        volume_dir: PathBuf::from("/ws/state/sessions/goal-id"),
    }];
    assert_eq!(
        id_of(select_by_title("advance openspec verification", &s).unwrap()),
        "goal-id"
    );
}
