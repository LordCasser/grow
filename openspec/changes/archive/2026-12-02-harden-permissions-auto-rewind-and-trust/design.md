# Design: Wave A Security, Auto Classifier, Rewind Modes, and Trust Hardening

## 1. Compound Shell Rule Matching (`permission.rs`)
- Normalize `is_shell_tool` to cover `bash`, `run_terminal_command`, `run_terminal_cmd` (with optional `Grow:` prefix).
- For shell commands in `evaluate_static_rules`:
  - Parse via `bash_splitting::try_parse_shell` + `try_parse_word_only_commands_sequence`.
  - Check `rules.deny` against both the full command string and every parsed command segment (fail-closed: any matching segment denies).
  - Check `detect_command_argument_hazard` against the full string and every segment.
  - Check `rules.ask` against both the full string and every parsed segment.
  - For `rules.allow`: a bare tool-level rule (no `(...)` argument pattern) allows the tool; a scoped `bash(pat)` rule only allows when the script cleanly decomposes into plain word-only segments with NO output file redirections (`>`, `>>`, `&>`, `&>>`) and EVERY segment matches at least one `rules.allow` pattern. Unparseable or redirection/substitution-bearing commands never match scoped wildcards.
- Remove `"web_fetch"` from `is_intrinsically_read_only_tool` so outbound network requests respect `Ask`/`Auto` gating.

## 2. Non-Bypassable Approvals & Subagent Escalation Prevention
- Extend `GateDisposition::RequireUserApproval { reason: String, non_bypassable: bool }`:
  - `StaticRuleVerdict::Ask { reason }` (both command-argument hazards and explicit `rules.ask`) sets `non_bypassable: true`.
  - Plain `PermissionMode::Ask` sets `non_bypassable: false`.
- In `tools.rs::evaluate_dynamic_approval`, when `non_bypassable == true`:
  - Do not allow `allow_all_edits_in_session` to bypass it.
  - Stamp `meta["nonBypassable"] = true`.
- In `controller.rs::spawn_interaction_driver`, set `InteractionPrompt::ToolApproval { non_bypassable }` from `protectedEdit` OR `metadata.nonBypassable == true`.
- In `pager/src/app/runtime_handler.rs::build_tool_approval_view`, omit `ALLOW_EDITS_SESSION_OPTION_ID` and `ENABLE_ALWAYS_APPROVE_OPTION_ID` when `conversation_id != "main"`, and show a clear non-bypassable label ("Yes, allow once") for non-edit non-bypassable prompts.
- In `controller.rs::resolve_interaction_for`, ignore root `allow_all_edits_in_session` and `switch_mode` mutations if the target interaction belongs to a non-`"main"` conversation; when `switch_mode` updates `"main"`, persist `meta.permission_mode`, bump `permission_mode_epoch`, and emit `RuntimeEvent::PermissionModeChanged`.

## 3. Auto-Mode Classifier Hardening (`auto_classifier.rs`, `tools.rs`)
- Truncate `args_str` in `build_auto_classifier_prompt` at a valid UTF-8 char boundary (`<= 4_000` bytes).
- Include `"run_terminal_command"` in `is_auto_fast_path_safe`; tighten `is_observational_shell_command` to strictly side-effect-free system/git/metadata queries (`pwd`, `whoami`, `uname`, `date`, `which`, `git status|log|rev-parse|branch` without delete/move flags, `cargo metadata`) — removing `cargo test|check|clippy|fmt`, `cat|head|tail`, and `git diff` (which can write via `--output` or execute via `--ext-diff`).
- Wrap `conv.probe(...)` in `tokio::time::timeout(AUTO_CLASSIFIER_TIMEOUT, ...)` (`15s`).
- Track `permission_mode_epoch: AtomicU64` on `LiveToolGateState`; snapshot before awaiting `probe` and recheck after `AutoVerdict::Allow` so a concurrent downgrade to `Ask` invalidates stale `Allow` verdicts.

## 4. Mode-Scoped `/rewind` and Real `RewindPreview` (`storage.rs`, `controller.rs`, `effects/mod.rs`)
- Add `ShadowGitCheckpoints::preview_rewind_to_point(&mut self, target_point_id: &str) -> io::Result<Vec<PathBuf>>` computing exact diff-tree affected paths without modifying workspace files.
- Add `RewindScope { All, ConversationOnly, FilesOnly }`, `RuntimeController::preview_rewind_for`, and `RuntimeController::rewind_session_with_mode_for`:
  - Reject rewind while `"main"` is active.
  - `ConversationOnly`: rewinds Solaris timeline only, leaves workspace disk untouched, bumps `recap_gate` epoch, and rehydrates session overrides.
  - `FilesOnly`: rewinds workspace files via `ShadowGitCheckpoints::rewind_to_point` only, leaving Solaris timeline untouched.
  - `All`: rewinds both Solaris timeline and workspace files, bumps `recap_gate` epoch, and rehydrates session overrides.
- Wire `Effect::RewindPreview` and `Effect::RewindExecute` in Pager to use `preview_rewind_for` and `rewind_session_with_mode_for` with exact `RewindMode` mapping.

## 5. Worktree Landing Security & Windows Folder Trust (`worktree.rs`, `trust.rs`)
- In `apply_isolated_worktree`, inspect both tracked modified paths (`git diff --name-only -z HEAD`) and untracked files before mutating `target_root`:
  - Reject any path targeting `.grow/` or `.git/` or classified as protected (`HardDeny` / `RequireDiffApproval`) by `permission::classify_protected_edit_path`.
  - Reject any untracked symlink whose target is absolute or resolves outside `target_root`.
- In `trust.rs`, restore `#[cfg(windows)] fn filesystem_entity_identity` via `windows::Win32::Storage::FileSystem::GetFileInformationByHandle` (`Win32_Storage_FileSystem` feature on `windows` dep in `crates/grow-runtime/Cargo.toml`).
