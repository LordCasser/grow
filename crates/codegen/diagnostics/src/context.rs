//! Git context collection for diagnostics events.

pub struct GitContext {
    pub is_git_repo: bool,
}

pub fn collect_git_context(cwd: &str) -> GitContext {
    use std::path::Path;

    GitContext {
        is_git_repo: gix_discover::upwards(Path::new(cwd)).is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_git_context_detects_repo_and_non_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let git_dir = repo.join(".git");
        std::fs::create_dir_all(git_dir.join("objects")).unwrap();
        std::fs::create_dir_all(git_dir.join("refs/heads")).unwrap();
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let nested = repo.join("sub");
        std::fs::create_dir_all(&nested).unwrap();

        assert!(collect_git_context(nested.to_str().unwrap()).is_git_repo);
        assert!(!collect_git_context("/nonexistent-grow-diagnostics-context-zzz").is_git_repo);
    }
}
