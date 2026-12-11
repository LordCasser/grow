# Proposal: Harden Folder Trust, Network/Sandbox Boundaries, Startup Config, and Skill Contracts

## Why

1. **Folder Trust & API Key Exfiltration Gaps**:
   - Release builds compiled via `cargo build --release` or `cargo install` without `GROW_VERSION` silently disable Folder Trust (`folder_trust_inert()`).
   - `repo_configs_present()` ignores project `[provider]`, `[models]`, `[skills]`, `[sandbox]`, and `[subagents]`, auto-trusting repositories that carry only those tables, while `merge_trusted_project_config()` lets project `[provider.<id>]` override `base_url`/headers/credentials on existing user providers and exfiltrate API keys.
2. **Network & Local Debug Surface Vulnerabilities**:
   - `web_fetch` validates DNS in `ssrf::check_ssrf` and then performs a second unpinned DNS lookup inside `reqwest`, leaving a TOCTOU DNS-rebinding SSRF window.
   - `/trajectory` binds `127.0.0.1` without a random capability token or `Host` header check (exposing full `journal.jsonl` transcripts via DNS rebinding), concatenates unescaped record fields into `innerHTML` (stored DOM XSS), and reads/parses the entire `journal.jsonl` even on `HEAD`.
   - `auto_update::download_silent` omits the `RELEASE_ARCHIVE_MAX_BYTES` size cap.
3. **Subprocess Sandbox & Shell Allowlist Bypasses**:
   - `sandbox` loads project `.grow/config.toml` `[sandbox.profiles]` without checking Folder Trust and leaves `<workspace>/.grow`, `.git/hooks`, and external `hooks-paths` writable inside OS-sandboxed child processes, while macOS Seatbelt allows unrestricted cross-process `(allow signal)`.
   - `permission.rs` / `bash_splitting.rs` strip leading `variable_assignment` nodes (`LD_PRELOAD=...`, `PATH=...`, `GIT_EXTERNAL_DIFF=...`) before evaluating `Bash(...)` allow rules and treat any redirect target ending in `/dev/null` (e.g., `>foo/dev/null`) as benign.
4. **TUI Startup Config & Skill Pipeline Regressions**:
   - Interactive TUI startup preloads only `$GROW_HOME/config.toml` via `RuntimeConfig::from_toml` and grants `--trust` after config construction, dropping trusted project `.grow/config.toml` settings (`mcp_servers`, `permissions`, `toolset`, `skills`, `subagents`, `goal`) on launch.
   - `presets.rs::render_agent_system_prompt_with_rules` silently swallows `resolve_preloaded_skills` failures and passes preloaded skill bodies through `minijinja` template evaluation.
   - Pager's `blocks_to_content_parts` discards `meta["grow/skillSelection"]`, breaking explicit host-side `/skill` expansion (especially `disable_model_invocation: true` skills and `$ARGUMENTS` substitution).
5. **Workspace Hygiene**:
   - 11 workspace crates omit `[lints] workspace = true`, 4 deprecated `Atomic*::fetch_update` calls emit compiler warnings, and unreferenced v2 `third_party/{sqlite-vec,nix-ohos}` directories remain in-tree.

## What Changes

- Enforce Folder Trust by default in all non-debug builds (and whenever `GROW_FOLDER_TRUST`, `GROW_VERSION`, or `GROW_TEST_VERSION` is present), detect `[provider]`/`[models]`/`[skills]`/`[sandbox]`/`[subagents]` in `repo_configs_present()`, and block project `.grow/config.toml` from overriding `base_url`, headers, or credential settings on existing user providers.
- Pin `web_fetch` connections to the SSRF-vetted `SocketAddr` list when no egress proxy is configured so DNS rebinding cannot reach loopback, link-local, or private addresses.
- Harden `/trajectory` with a 128-bit random capability path token, strict `Host` validation, `Content-Security-Policy`, full HTML entity escaping, metadata-only `HEAD` responses, and bounded journal reads; apply `RELEASE_ARCHIVE_MAX_BYTES` to `auto_update::download_silent`.
- Gate project `[sandbox.profiles]` on `is_folder_trusted(workspace)` (via structural trust pass-through or user-only fallback when untrusted), enforce kernel write-deny on `<workspace>/.grow`, `.git/hooks` (including resolved `git-common-dir/hooks`), and configured global hook sources in macOS Seatbelt and Linux `bwrap`, and scope Seatbelt signals to `(target same-sandbox)`.
- Reject leading shell `variable_assignment` nodes in `extract_shell_segments_for_allow` and require exact `/dev/null` destination matching in `script_has_unsafe_file_redirect`.
- Grant `--trust` before building `RuntimeConfig` on TUI startup and load merged trusted project config cleanly; isolate preloaded skill bodies from `minijinja` evaluation while logging load errors; and expand explicit `grow/skillSelection` slash invocations on the host before Solaris prompt submission.
- Add `[lints] workspace = true` across all workspace crates, migrate deprecated `fetch_update` calls, and remove unreferenced `third_party/{sqlite-vec,nix-ohos}`.

## Capabilities

### Modified Capabilities
- `configuration-rules`: Enforce Folder Trust on local release builds and provider/skill/sandbox project tables, prevent project provider endpoint/credential hijacking, merge trusted project config on TUI startup after `--trust`, isolate preloaded skills from `minijinja`, and expand host `/skill` selections.
- `tool-authorization`: Block shell environment-assignment prefixes and non-`/dev/null` path suffixes from matching scoped `Bash(...)` static allowlists, and pin `web_fetch` SSRF checks to resolved socket addresses.
- `sandbox-boundary`: Gate project sandbox profiles on Folder Trust, enforce kernel write-deny on `.grow`, `.git/hooks`, and global hook paths in subprocess sandboxes, and restrict Seatbelt signal targets.
- `client-surfaces`: Harden `/trajectory` local HTTP server against DOM XSS, DNS rebinding, and unbounded `HEAD` reads, and bound silent auto-update downloads.
