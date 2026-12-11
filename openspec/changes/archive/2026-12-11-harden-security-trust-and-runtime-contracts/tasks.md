# Tasks: Harden Folder Trust, Network/Sandbox Boundaries, Startup Config, and Skill Contracts

- [x] 1. Harden `trust.rs` (`folder_trust_inert`, `repo_configs_present`, `is_folder_trusted_in`) and `config.rs` (`merge_trusted_project_config` provider credential/endpoint protection) with unit and integration tests.
- [x] 2. Pin `web_fetch` DNS resolution through an SSRF-validating `reqwest::dns::Resolve` resolver so TOCTOU DNS rebinding is blocked at connect time.
- [x] 3. Harden `trajectory.rs` with random capability path token, `Host` validation, `Content-Security-Policy`, full HTML escaping, metadata-only `HEAD`, and bounded journal reading; cap `auto_update::download_silent` with `RELEASE_ARCHIVE_MAX_BYTES`.
- [x] 4. Harden `sandbox` (`profiles.rs`, `subprocess.rs`) to gate project `[sandbox.profiles]` on trusted workspaces, kernel write-deny `<workspace>/.grow`, `.git/hooks`, and global hook paths, and scope macOS Seatbelt `signal` to `(target same-sandbox)`.
- [x] 5. Fix `permission.rs` to block leading `variable_assignment` prefixes on static `Bash(...)` allow rules and require exact `/dev/null` redirect targets.
- [x] 6. Fix TUI startup `--trust` ordering and trusted project `.grow/config.toml` loading in `cli/src/main.rs` and `pager/src/app/mod.rs`, and guard `macos_modifiers` against headless/SSH CoreGraphics HID hangs.
- [x] 7. Isolate preloaded skills from `minijinja` in `presets.rs` with error logging, and wire host-side `/skill` (`grow/skillSelection`) expansion from Pager into `RuntimeController`.
- [x] 8. Add `[lints] workspace = true` to member `Cargo.toml` manifests, replace 4 `Atomic*::fetch_update` calls with CAS loops, remove unused root `[workspace.package] license` and dead `third_party/{sqlite-vec,nix-ohos}`, and update `openspec/backlog.md`.
