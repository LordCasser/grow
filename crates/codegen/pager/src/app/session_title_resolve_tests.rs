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

#[test]
fn worktree_failure_message_hint_follows_threaded_provenance() {
    let msg = worktree_resume_failure_message(Some("typo title"), "restore failed");
    assert!(msg.contains("couldn't resume worktree session: restore failed"));
    assert!(msg.contains("no session id or title matched"), "{msg}");
    assert!(msg.contains("grow sessions search"), "{msg}");
    let resolved_msg = worktree_resume_failure_message(None, "restore failed");
    assert_eq!(
        resolved_msg,
        "couldn't resume worktree session: restore failed"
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
