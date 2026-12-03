//! `GROW_HOME` override tests in an isolated binary so `grow_home()`'s
//! process-wide `OnceLock` initializes from the overridden env var.

use std::path::PathBuf;

#[test]
fn grow_home_override_path_helpers() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let raw_home = tmp.path().to_path_buf();
    let grow_home = config::canonicalize_grow_path(&raw_home);
    unsafe {
        std::env::set_var("GROW_HOME", &raw_home);
    }

    assert_eq!(pager::util::user_config_toml_path(), grow_home.join("config.toml"));
    assert_eq!(pager::util::display_grow_home_prefix(), "$GROW_HOME");
    assert_eq!(
        pager::util::display_user_grow_path("config.toml"),
        "$GROW_HOME/config.toml"
    );

    let skill_path = grow_home.join("skills/commit/SKILL.md");
    assert_eq!(
        pager::util::abbreviate_path(&skill_path.display().to_string()),
        "$GROW_HOME/skills/commit/SKILL.md"
    );

    // Copy-toast paths follow the same abbreviation convention, so a custom
    // $GROW_HOME outside $HOME still displays short.
    assert_eq!(
        pager::clipboard::display_copy_path(&grow_home.join("state/last-copy.txt")),
        "$GROW_HOME/state/last-copy.txt"
    );

    assert!(pager::util::is_under_user_grow_home(&skill_path));
    assert!(!pager::util::is_under_user_grow_home(
        PathBuf::from("/tmp/other").as_path()
    ));
}
