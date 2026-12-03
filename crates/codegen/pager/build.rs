use std::process::Command;

#[path = "../version/git_identity.rs"]
mod git_identity;

fn main() {
    let manifest_dir = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"),
    );
    for path in git_identity::watch_paths(&manifest_dir) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rerun-if-env-changed=GROW_VERSION");
    println!("cargo:rerun-if-env-changed=SOLARIS_CORE_VERSION");

    let commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    let version = std::env::var("GROW_VERSION")
        .or_else(|_| std::env::var("CARGO_PKG_VERSION"))
        .unwrap_or_else(|_| "0.0.0".to_string());

    println!(
        "cargo:rustc-env=VERSION_WITH_COMMIT={} ({})",
        version, commit
    );

    if let Some(solaris_version) = resolve_solaris_core_version(&manifest_dir) {
        println!("cargo:rustc-env=SOLARIS_CORE_VERSION={solaris_version}");
    }
}

fn resolve_solaris_core_version(manifest_dir: &std::path::Path) -> Option<String> {
    if let Ok(explicit) = std::env::var("SOLARIS_CORE_VERSION") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let lock_path = manifest_dir.join("../../../Cargo.lock");
    if lock_path.exists() {
        println!("cargo:rerun-if-changed={}", lock_path.display());
        if let Ok(contents) = std::fs::read_to_string(&lock_path) {
            return parse_package_version_from_lock(&contents, "solaris-agent");
        }
    }
    None
}

fn parse_package_version_from_lock(contents: &str, pkg: &str) -> Option<String> {
    let mut in_pkg = false;
    let mut matched_name = false;
    for raw in contents.lines() {
        let line = raw.trim();
        if line == "[[package]]" {
            in_pkg = true;
            matched_name = false;
            continue;
        }
        if !in_pkg {
            continue;
        }
        if let Some(rest) = line.strip_prefix("name = ") {
            matched_name = rest.trim_matches('"') == pkg;
        } else if matched_name && let Some(rest) = line.strip_prefix("version = ") {
            let ver = rest.trim_matches('"').trim();
            if !ver.is_empty() {
                return Some(ver.to_string());
            }
        }
    }
    None
}
