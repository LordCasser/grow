//! Gitignore integration for AGENTS.md and skills discovery.

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::path::{Path, PathBuf};

pub fn build_gitignore(repo_root: Option<&Path>) -> Option<Gitignore> {
    // No repo root → no gitignore rules to apply.
    let root = repo_root?;
    let mut builder = GitignoreBuilder::new(root);

    let repo_gitignore = root.join(".gitignore");
    if repo_gitignore.exists() {
        let _ = builder.add(&repo_gitignore);
    }

    if let Some(global_path) = get_global_gitignore_path()
        && global_path.exists()
    {
        let _ = builder.add(&global_path);
    }

    builder.build().ok()
}

pub fn is_ignored(path: &Path, gitignore: Option<&Gitignore>, repo_root: Option<&Path>) -> bool {
    let Some(gi) = gitignore else {
        return false;
    };
    tools::gitignore::is_ignored(gi, path, repo_root)
}

fn get_global_gitignore_path() -> Option<PathBuf> {
    // Match Git and `gix_path::env::home_dir()`: honor `$HOME` first (including on
    // Windows Git Bash / MSYS2 / tests), falling back to `dirs::home_dir()`.
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::home_dir);
    let configured = gix_config::File::from_globals()
        .ok()
        .and_then(|cfg| cfg.path("core.excludesFile"))
        .and_then(|path| {
            path.interpolate(gix_config::path::interpolate::Context {
                home_dir: home.as_deref(),
                ..Default::default()
            })
            .ok()
        });
    configured.or_else(|| home.map(|h| h.join(".gitignore")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    struct EnvGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        fn set(key: &'static str, val: impl AsRef<std::ffi::OsStr>) -> Self {
            let prev = std::env::var_os(key);
            unsafe { std::env::set_var(key, val) };
            Self { key, prev }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => unsafe { std::env::set_var(self.key, v) },
                None => unsafe { std::env::remove_var(self.key) },
            }
        }
    }

    #[test]
    #[serial(home_env)]
    fn global_excludes_file_resolves_include_and_tilde() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let included = home.join("extra.gitconfig");
        let excludes = home.join("my_global_ignore");
        std::fs::write(&excludes, "*.secret\n").unwrap();
        std::fs::write(&included, "[core]\n\texcludesFile = ~/my_global_ignore\n").unwrap();
        let gitconfig = home.join(".gitconfig");
        std::fs::write(&gitconfig, "[include]\n\tpath = ~/extra.gitconfig\n").unwrap();

        let _home_guard = EnvGuard::set("HOME", home);
        let _global_guard = EnvGuard::set("GIT_CONFIG_GLOBAL", &gitconfig);
        let _nosys_guard = EnvGuard::set("GIT_CONFIG_NOSYSTEM", "1");

        let resolved = get_global_gitignore_path().expect("resolved excludesFile");
        assert_eq!(resolved, excludes);
    }
}
