//! Ordered user roots shared by Agent and Skill discovery.
//!
//! Resolves from `$GROW_HOME` when set (falling back to `$HOME/.grow`) so user-level
//! agent and skill discovery stays aligned with `GrowPaths` and live config watchers.

use std::path::{Path, PathBuf};

pub(crate) fn user_roots_with_grow_home(
    home: Option<&Path>,
    grow_home: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(gh) = grow_home {
        return vec![gh.to_path_buf()];
    }
    home.into_iter().map(|h| h.join(".grow")).collect()
}

pub(crate) fn active_user_roots() -> Vec<PathBuf> {
    config::user_grow_home().into_iter().collect()
}

pub(crate) fn user_subdirs_with_grow_home(
    home: Option<&Path>,
    grow_home: Option<&Path>,
    subdir: &str,
) -> Vec<PathBuf> {
    user_roots_with_grow_home(home, grow_home)
        .into_iter()
        .map(|root| root.join(subdir))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grow_home_takes_precedence_over_home_dot_grow() {
        let home = Path::new("/home/test");
        let custom = Path::new("/tmp/custom-grow");
        assert_eq!(
            user_subdirs_with_grow_home(Some(home), Some(custom), "agents"),
            vec![custom.join("agents")]
        );
        assert_eq!(
            user_subdirs_with_grow_home(Some(home), None, "agents"),
            vec![home.join(".grow/agents")]
        );
        assert!(user_subdirs_with_grow_home(None, None, "agents").is_empty());
    }
}
