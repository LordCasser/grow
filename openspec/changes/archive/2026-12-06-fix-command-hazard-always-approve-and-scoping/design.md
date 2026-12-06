# Design: fix-command-hazard-always-approve-and-scoping

## Problem & First-Principles Analysis

### Root Causes
1. **Conflation of explicit user policy (`rules.ask`) with heuristic allowlist guards (`detect_command_argument_hazard`)**:
   - In `crates/grow-runtime/src/permission.rs`, `evaluate_static_rules` runs `detect_command_argument_hazard` before `rules.ask` and returns `StaticRuleVerdict::Ask { reason }` for both.
   - `decide_permission_disposition` maps every `StaticRuleVerdict::Ask` to `GateDisposition::RequireUserApproval { reason, non_bypassable: true }`, blocking `PermissionMode::AlwaysApprove` (both root and `[subagents].permission_mode = "always-approve"`), `PermissionMode::Auto`, and `sandbox::should_auto_allow_bash()`.
   - From first principles, command-argument hazards exist to prevent ostensibly read-only scoped wildcards (`Bash(rg *)`, `Bash(find *)`, `Bash(git *)`) and `Auto` observational fast-paths from waving through embedded command execution flags. In `AlwaysApprove` mode (or under bare `Bash` allow / `sandbox::should_auto_allow_bash()`), arbitrary shell commands (`sh -c`, `rm -rf`, `xargs`, `python3`) already run without prompting; blocking `find -exec` as `non_bypassable` adds no real security boundary while breaking unattended root and subagent execution.
   - Real non-bypassable boundaries remain strictly intact: `rules.deny`, explicit `rules.ask`, Host Protected-Path Gate (`evaluate_protected_edit_targets`), `PreToolUse` deny hooks, Plan approval (`plan_control(submit|amend)`), and child `ROOT_ONLY_CONTROL_TOOLS`.

2. **Ordering hazard on naive split**:
   - Explicit `rules.ask` MUST be evaluated strictly before command-argument hazards so a command matching both `rules.ask` (e.g. `Bash(find *)`) and a hazard (`find . -exec ...`) still resolves to `StaticRuleVerdict::Ask` (`non_bypassable: true`) in `AlwaysApprove`.

3. **Unscoped token scan & wrapper/quoting pitfalls**:
   - Global token scanning false-positives on unrelated commands (`echo -delete`, `jq -n --arg x -exec '$x'`, `rg 'core.fsmonitor=' src/`, `mytool --pre=1`) and misses mixed-case git config keys (`Core.FsMonitor=`).
   - Conversely, naively reusing `all_commands_from_script` + `normalize_command_words` introduces double-decoding bugs (`find . -name "'-delete'"`), drops leading `variable_assignment`s (`GIT_CONFIG_PARAMETERS="'core.fsmonitor=evil'" git status`), misses quoted/escaped or case-insensitive/Windows wrappers (`e\nv`, `/usr/bin/ENV`, `TIMEOUT.EXE`, `env -- FOO=1`, `stdbuf --output L`), misses `sh -c`/`eval`/`sudo`/`doas`/`nohup`/`xargs`, and fails to re-tokenize packed strings (`env -iS 'rg --pre=sh foo'`, `(find . -delete)`) in fail-closed fallback.

4. **Pager `Ask`-mode escalation and `headless.rs` subagent boundary**:
   - In `crates/codegen/pager/src/app/runtime_handler.rs:1178-1205, 1333-1341`, exposing `"allow-always"` when `non_bypassable == false` on hazardous or unparsed shell prompts either adds a dead-end prefix rule that still triggers `CommandHazard`, or silently escalates to bare `"bash"`/`"run_terminal_command"` when `bash_highlights` is `None` (e.g., `timeout 5 find ...`, subshells).
   - In `crates/codegen/pager/src/headless.rs:575-596`, `interaction_resolution_for_headless` does not check `conversation_id == "main"`, so turning `CommandHazard` into `non_bypassable: false` would let headless root `AlwaysApprove` auto-approve an `Ask`-mode child subagent's prompt.

## Architecture & Module Contracts

### 1. `StaticRuleVerdict` and `evaluate_static_rules` (`crates/grow-runtime/src/permission.rs`)

Add `StaticRuleVerdict::CommandHazard { reason: String }` and fix stale doc comments (`deny > ask > allow`):
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaticRuleVerdict {
    Allow,
    Deny { reason: String },
    Ask { reason: String },
    CommandHazard { reason: String },
    NoMatch,
}
```

Strict evaluation order in `evaluate_static_rules(rules, tool_name, subject)`:
1. **`rules.deny`** (matches raw `subject` OR any parsed `shell_segments`) -> `StaticRuleVerdict::Deny { reason }`.
2. **Explicit `rules.ask`** (matches raw `subject` OR any parsed `shell_segments`) -> `StaticRuleVerdict::Ask { reason }`.
3. **Shell tool branch** (`is_shell_tool(tool_name)` with `Some(cmd)`):
   - **3a. Unrestricted bare tool allow OR exact non-wildcard full-command allow**:
     - Bare tool rule (`is_bare_tool_rule(p) && matches_rule(p, tool_name, Some(cmd))`, e.g. `"Bash"`), OR
     - Exact scoped rule (`is_exact_scoped_shell_allow(p, tool_name, cmd)`: `tool(arg_pat)` where `tool` matches the shell tool, `arg_pat.trim()` is non-empty, `arg_pat` contains neither `*` nor `?`, and `arg_pat.trim() == cmd.trim()`) -> `StaticRuleVerdict::Allow`.
     - This preserves `openspec/specs/tool-authorization/spec.md`'s exact-invocation grant rule while never admitting wildcards (`Bash(rg *)`, `Bash(*)`, `Bash(find *)`, `Bash(git *)`).
   - **3b. Command-argument hazard check**:
     - `if let Some(hazard) = detect_command_argument_hazard(cmd)` -> `StaticRuleVerdict::CommandHazard { reason: hazard }`.
     - Runs strictly before wildcard/scoped shell `allow` rules so no wildcard allow rule can wave a hazard through.
   - **3c. Scoped shell `rules.allow`**:
     - `extract_shell_segments_for_allow(cmd)` where every segment matches `rules.allow` and no unsafe file redirect exists -> `StaticRuleVerdict::Allow`.
   - **3d.** Otherwise -> `StaticRuleVerdict::NoMatch`.
4. **Non-shell `rules.allow`** -> `StaticRuleVerdict::Allow`.
5. Otherwise -> `StaticRuleVerdict::NoMatch`.

### 2. `decide_permission_disposition` (`crates/grow-runtime/src/permission.rs`)

```rust
let command_hazard_reason = match evaluate_static_rules(rules, tool_name, subject) {
    StaticRuleVerdict::Deny { reason } => return GateDisposition::DenyImmediately(reason),
    StaticRuleVerdict::Ask { reason } => {
        return GateDisposition::RequireUserApproval {
            reason,
            non_bypassable: true,
        };
    }
    StaticRuleVerdict::Allow => return GateDisposition::AllowImmediately,
    StaticRuleVerdict::CommandHazard { reason } => Some(reason),
    StaticRuleVerdict::NoMatch => None,
};
```
Then:
- `if is_intrinsically_read_only_tool(tool_name) || mcp_read_only_hint` -> `AllowImmediately`.
- `if is_shell_tool(tool_name) && sandbox::should_auto_allow_bash()` -> `AllowImmediately`.
- `match mode`:
  - `PermissionMode::AlwaysApprove` -> `GateDisposition::AllowImmediately` (applies to root and `[subagents].permission_mode = "always-approve"`).
  - `PermissionMode::Auto` -> `GateDisposition::ConsultAutoClassifier` (`auto_classifier::is_observational_shell_command` also calls `detect_command_argument_hazard`, guaranteeing hazardous commands never take the observational fast-path).
  - `PermissionMode::Ask` -> `GateDisposition::RequireUserApproval { reason: command_hazard_reason.unwrap_or_else(...), non_bypassable: false }`.

### 3. Command-Scoped `detect_command_argument_hazard` (`crates/grow-runtime/src/permission.rs`)

Implement a clean, single-pass-decoding, tree-sitter-backed detector with bounded recursion (`MAX_HAZARD_RECURSION_DEPTH = 4`, `MAX_WRAPPER_PEEL_DEPTH = 16`):

1. **AST extraction (`extract_decoded_commands(script) -> Option<Vec<DecodedShellCommand>>`)**:
   - Parse with `bash_splitting::try_parse_shell(script)?`; reject if `root.has_error()`.
   - Walk the AST allowing only plain command-sequence node kinds (`program`, `list`, `pipeline`, `redirected_statement`, `file_redirect`, `file_descriptor`, `heredoc_*`, `comment`, `command`, `command_name`, `variable_assignment`, `variable_name`, `word`, `number`, `string`, `string_content`, `raw_string`, `concatenation`) and safe operators (`&&`, `||`, `;`, `|`, quotes, `=`, redirects); any substitution (`$(...)`, `` `...` ``, `${...}`), subshell `(...)`, control flow, or unknown node returns `None` -> triggers fail-closed fallback.
   - For each `command` node (sorted by `start_byte`):
     - Collect `env_assignments: Vec<String>` from `variable_assignment` children (decoding RHS literal quotes where possible via `decode_shell_literal_spelling` and keeping raw text if decoding fails).
     - Collect `words: Vec<String>` from every command-name/argument child (`command_name`, `word`, `number`, `string`, `raw_string`, `concatenation`) by taking the child's raw UTF-8 source slice and calling `bash_splitting::decode_shell_literal_spelling(raw)?` **exactly once** (with `decode_shell_literal_spelling` eliding POSIX `\<newline>` line continuations in unquoted and double-quoted modes while keeping single-quoted text literal).
       - Handles empty strings (`""`), quoted/escaped command names (`'rg'`, `e\nv`, `r""g`), and quoted concatenations (`--pre""=sh`, `\-exec`) uniformly without double-decoding already-dequoted tokens (so `find . -name "'-delete'"` decodes once to `'-delete'`, NOT `-delete`).
     - Skip assignment-only commands (`words.is_empty()`), avoiding any empty-slice panic.

2. **Normalized wrapper peeling & inline-shell recursion (`inspect_decoded_command(cmd, depth)`)**:
   - Normalize executable basenames via `normalize_program_basename(word)`: `word.rsplit(['/', '\\']).next()` -> ASCII lowercase -> strip trailing `.exe`.
   - Maintain mutable `env_assignments` (seeded from AST `variable_assignment`s) and slice `current = cmd.words.as_slice()`.
   - Loop up to `MAX_WRAPPER_PEEL_DEPTH`:
     - If `current.is_empty()` -> `None`.
     - Match `normalize_program_basename(&current[0])`:
       - **`"command"`**: peel `-p`, `--`; stop/return `None` on info-only `-v`/`-V` only? No — keep conservative: `-v`/`-V` prints command path rather than executing, wait: to stay simple and fail-closed, treat any unknown flag (anything other than `-p`/`--`) as uncertain -> fail closed.
       - **`"exec"`**: peel `-c`, `-l`, `-a <name>`, `--`; unknown flag -> uncertain.
       - **`"builtin"`**: peel `--`; unknown flag -> uncertain.
       - **`"env"`**: peel `-`, `-i`, `-0`, `--ignore-environment`, `--null`, `-v`, `--debug`, `-u`/`--unset <v>`, `-P`/`--path <p>`, `-a`/`--argv0 <a0>`, `-C`/`--chdir <d>`, `--unset=...`, `--chdir=...`, `--path=...`, `--argv0=...`, and `NAME=VALUE` (appending to `env_assignments`). On `--`, stop option parsing AND **continue** skipping/collecting `NAME=VALUE` assignments after `--` before landing on the inner command. On `-S`/`--split-string` (including combined short clusters like `-iS`), extract the split-string payload and recurse (`depth + 1`); if recursion returns `None` while trailing arguments remain after the `-S` operand (e.g., `env -S 'rg' --pre=sh foo`), or if the payload uses env-S metasyntax / depth is exhausted / options are unknown, mark uncertain (fail closed).
       - **`"timeout"`**: peel `-k`/`-s`/`--kill-after`/`--signal` (+value or `=...`), `--preserve-status`, `--foreground`, `-v`/`--verbose`, `--`, then mandatory `DURATION`. Missing operand or unknown flag -> uncertain.
       - **`"nice"`**: peel `-n`/`--adjustment` (+value or `=...`), `--`; unknown flag -> uncertain.
       - **`"ionice"`**: peel `-c`/`-n`/`-p`/`-P`/`-u`/`--class`/`--classdata`/`--pid`/`--pgid`/`--uid` (+value or `=...`), `-t`/`--ignore`, `--`; unknown flag -> uncertain.
       - **`"chrt"`**: peel known flags (`-a`, `-b`, `-d`, `-f`, `-i`, `-o`, `-r`, `-R`, `-v`, `-m`, long forms), `--`, then mandatory `PRIORITY`; unknown flag -> uncertain.
       - **`"stdbuf"`**: peel `-i`/`-o`/`-e`/`--input`/`--output`/`--error` (+value or `=...`), `--`; unknown flag -> uncertain.
       - **`"nohup"`**: peel optional `--`; unknown flag -> uncertain.
       - **`"sudo"`**: peel known no-arg flags (`-A`, `-b`, `-E`, `-H`, `-i`, `-k`, `-K`, `-n`, `-P`, `-S`, `-s`, `-v`, `--preserve-env`, etc.), value-taking flags (`-C`, `-D`, `-g`, `-h`, `-p`, `-r`, `-R`, `-t`, `-T`, `-u`, `-U`, `--user`, `--group`, `--chdir`, `--prompt`, plus `=...` including `--preserve-env=...`), `--`, and `NAME=VALUE` (appending to `env_assignments`); unknown flag -> uncertain.
       - **`"doas"`**: peel `-L`, `-n`, `-s`, `-C <cfg>`, `-u <user>`, `--`; unknown flag -> uncertain.
       - **`"xargs"`**: peel known no-arg flags (`-0`, `-p`, `-r`, `-t`, `-x`, `--null`, `--interactive`, `--no-run-if-empty`, `--verbose`, `--exit`), value-taking flags (`-a`, `-d`, `-E`, `-I`, `-J`, `-L`, `-n`, `-P`, `-s`, long forms, attached `-I...`/`-n...`/`-P...`/`--...=...`), `--`; unknown flag -> uncertain.
       - **`"sh" | "bash" | "zsh" | "dash" | "ksh" | "ash"`**: keep scanning shell options past `-c` until `--` or the first non-option operand, treating `-o`/`+o`/`-O`/`+O`/`--rcfile`/`--init-file` as value-taking and marking any unknown flag as `uncertain` (fail closed); if `-c` (or combined short cluster like `-lc`, `-ec`, `-euxc` containing `'c'`) was seen, recurse `detect_command_argument_hazard_with_depth(script, depth + 1)` (fail-closed if depth exhausted); otherwise return `None`.
       - **`"eval"`**: skip optional `--`, join remaining args with `' '` and recurse `detect_command_argument_hazard_with_depth(&joined, depth + 1)` (fail-closed if depth exhausted).
       - **Anything else**: break loop with resolved command `current`.
     - If loop exhausts `MAX_WRAPPER_PEEL_DEPTH` while still on a wrapper -> uncertain.
   - If uncertain: run `detect_hazard_in_words_fail_closed(&cmd.words)` (re-tokenizing each word via `split_fallback_tokens` so packed strings like `env -iS 'rg --pre=sh foo'` and `env -S 'find . -exec id \;'` are split and scanned across all 3 hazard families) AND scan `env_assignments` with `check_git_hazard`.
   - Otherwise, check resolved `prog = normalize_program_basename(&current[0])`:
     - `"rg" | "ripgrep"` -> scan `&current[1..]` (NEVER stopping at `--`) with `check_ripgrep_hazard`.
     - `"git"` -> scan `&env_assignments` and `&current[1..]` with `check_git_hazard` (ASCII case-insensitive match for `core.fsmonitor=`, `core.sshcommand=`, `core.pager=`, `protocol.ext.allow=`).
     - `"find" | "gfind"` -> scan `&current[1..]` with `check_find_hazard` (`-exec`, `-execdir`, `-ok`, `-okdir`, `-delete`).
     - Any other executable -> `None`.

3. **Fail-closed fallback (`detect_hazard_in_raw_fallback(text)`)**:
   - Used when AST parsing returns `None` (e.g., `(find . -delete)`, `echo ok && $(rg --pre=sh foo)`) or when a wrapper peel is uncertain/exhausted.
   - `split_fallback_tokens(text)` splits via `shlex::split` (fallback `split_whitespace`), then splits each piece on shell delimiters (`(`, `)`, `;`, `&`, `|`, `\n`, `\r`) and trims matching outer quotes if nested, scanning every resulting token against all 3 hazard checks.

### 4. Pager Approval Surface & Headless Hardening

1. **`crates/codegen/pager/src/app/runtime_handler.rs`**:
   - Include `"run_terminal_cmd"` alongside `"bash"` and `"run_terminal_command"` in `is_shell` (`build_tool_approval_view` and `map_permission_response_to_resolution`).
   - In `build_tool_approval_view`: compute `has_command_hazard = is_shell && !cmd.is_empty() && grow_runtime::permission::detect_command_argument_hazard(cmd).is_some()`. Only offer `"allow-always"` for shell prompts when `bash_highlights.is_some() && !has_command_hazard`. (`ENABLE_ALWAYS_APPROVE_OPTION_ID` on root prompts remains available.)
   - In `map_permission_response_to_resolution`: when `opt == "allow-always"` on a shell tool and `BashCommandSelectedTerms` is absent or empty, return `remember_rule = None` instead of falling back to bare `Some(normalized.to_owned())`.
   - Update stale test comment at line 3767.

2. **`crates/codegen/pager/src/headless.rs`**:
   - In `interaction_resolution_for_headless`:
     - Restrict `AlwaysApprove` auto-approval to `conversation_id == "main" && permission_mode == PermissionMode::AlwaysApprove && !non_bypassable`.
     - Return accurate rejection feedback for non-bypassable vs child-subagent vs ordinary non-interactive approvals.

### 5. Non-Goals & Backlog

- No new configuration keys.
- Record two pre-existing unrelated hardening items in `openspec/backlog.md`: (1) `extract_shell_segments_for_allow` ignoring leading `variable_assignment`s such as `LD_PRELOAD`/`PATH`/`RIPGREP_CONFIG_PATH`, and (2) `script_has_unsafe_file_redirect` using `ends_with("/dev/null")` suffix matching.

## Verification Strategy

1. `crates/grow-runtime/src/permission.rs` unit tests covering:
   - All 3 hazard families (`rg --pre`/`--hostname-bin`/`rg --glob -- --hostname-bin helper`, `git -c core.fsmonitor=`/`Core.FsMonitor=`/`GIT_CONFIG_PARAMETERS`, `find -exec`/`-delete`/`gfind`) across `Ask`, `Auto`, and `AlwaysApprove`.
   - Precedence: `rules.deny` > explicit `rules.ask` (still `non_bypassable: true` even on `find -exec` in `AlwaysApprove`) > bare `"Bash"` / exact non-wildcard allow > `CommandHazard` (blocks `Bash(rg *)`, `Bash(find *)`, `Bash(git *)`, `Bash(*)`) > scoped `rules.allow`.
   - Wrappers & evasions: `env`, `env -- FOO=1`, `env -S`, `env -iS`, `command env -S`, `e\nv`, `/usr/bin/ENV`, `TIMEOUT.EXE`, `stdbuf --output L`, `nohup`, `sudo`, `doas`, `xargs`, `sh -c`, `bash -lc`, `eval`, quote concatenation (`rg --pre""=sh`, `find . \-exec`), subshells `(find . -delete)`, assignment-only (`FOO=1 && echo ok`), empty string (`rg "" --pre=sh`).
   - Non-hazard false-positive avoidance: `echo -delete`, `jq -n --arg x -exec '$x'`, `rg 'core.fsmonitor=' src`, `rg --pre-glob '*.txt' foo`, `find . -name "'-delete'"`, `GIT_PAGER=cat git log`.
2. `crates/grow-runtime/src/tools.rs` & `auto_classifier.rs` tests:
   - Subagent with `subagent_permission_mode = AlwaysApprove` auto-approves `find . -exec shasum -a 256 {} \;` while root is `Ask`, yet still enforces explicit `rules.ask` and `ProtectedEditPermission`.
   - `is_auto_fast_path_safe` continues returning `false` for hazardous commands.
3. `crates/codegen/pager/src/app/runtime_handler.rs` & `headless_tests.rs` tests:
   - Pager omits `"allow-always"` for hazardous shell commands and unparsed shell commands (`timeout 5 find . -exec ...`), and `map_permission_response_to_resolution` never falls back to bare `"bash"`/`"run_terminal_command"`.
   - `interaction_resolution_for_headless` denies child `ToolApproval` prompts even when root runs in `AlwaysApprove` and `non_bypassable == false`.
4. Full verification under Rust `1.93.1`: `cargo test -p grow-runtime`, `cargo test -p pager --lib`, `cargo clippy`, and `openspec validate --all --strict --no-interactive`.
