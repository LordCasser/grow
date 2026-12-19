# Permissions and Safety

Control what Grow can access and execute across four independent defense layers: permission modes, static `deny > ask > allow` rules, non-bypassable host protected-path fences, lifecycle hooks, and the OS-level subprocess sandbox.

- **Permission modes** set the session baseline (`ask`, `auto`, or `always-approve`).
- **Static `[permissions]` rules** explicitly allow, force confirmation on, or hard-block specific tools and arguments.
- **Protected-path fences** prevent agent file tools from tampering with internal `$GROW_HOME` state and force Unified Diff review on configuration and extension edits.

---

## Permission Modes

When the model calls a mutating tool, runs a shell command, fetches a URL, or invokes an MCP tool, Grow evaluates the active permission mode after checking hooks, protected paths, and static `[permissions]` rules.

### Available Modes

| Mode | What runs without prompting | Best for |
| ---- | --------------------------- | -------- |
| `ask` (default) | Intrinsically read-only tools, MCP tools with `readOnlyHint`, and explicit `allow` matches | Interactive day-to-day development |
| `auto` | Intrinsically read-only tools, safe single-statement observational commands, and workspace actions approved by the Auto safety classifier (` block` / timeout escalates to user prompt) | Interactive sessions that want fewer interruptions |
| `always-approve` | Tool calls not blocked by `pre_tool_use` hooks, protected-path fences, `deny` rules, or explicit `ask` rules | Trusted headless scripts and CI automation |

### Setting the Mode

**Interactive TUI:**
- Press `Ctrl+X P` or run `/permission` to open the mode picker, or switch directly with `/permission ask`, `/permission auto`, or `/permission always-approve`.
- Use `/settings` to persist your default permission mode in `$GROW_HOME/config.toml`.

**CLI:**

```bash
grow --permission-mode auto
grow -p "Run the test suite" --permission-mode always-approve
grow -p "Deploy safely" --permission-mode always-approve --deny 'Bash(rm -rf *)'
```

**Configuration (`~/.grow/config.toml` only — user-only security setting):**

```toml
[permissions]
mode = "ask"               # "ask" | "auto" | "always-approve"

# Optional separate default mode for child subagent conversations (inherits root mode when omitted)
[subagents]
permission_mode = "auto"   # "ask" | "auto" | "always-approve"
```

`[ui] permission_mode` is also accepted as an alias for `[permissions] mode`. A project `.grow/config.toml` cannot override `[permissions] mode` or `[subagents] permission_mode`.

### Auto Mode Classifier

In `auto` mode, Grow minimizes interruptions without blind pass-through:

1. **Fast path (zero extra LLM calls)**: Intrinsically read-only tools, local session-control helpers (`load_skill`, `plan_control`, `get_goal`, `update_goal`, `kill_task`), and simple single-statement observational shell commands (`pwd`, `whoami`, `uname`, `date`, `which`, `git status`, `git log`, `git rev-parse`, read-only `git branch`, `cargo metadata`) with zero shell metacharacters, redirections, or flag hazards run immediately.
2. **Structured LLM safety probe**: Other mutating or shell tool calls invoke Solaris `ConversationHandle::probe(...)` with a strict JSON Schema (`{"verdict": "allow" | "block", "reason": "..."}` and a 15-second timeout). Normal local workspace edits, builds, and tests are allowed; destructive git commands, credential/outside-workspace mutations, remote pushes, privilege escalation, or untrusted scripts are flagged and escalated to an interactive approval prompt (instead of executing silently).

You can dedicate a fast, low-cost model to Auto safety probes under `[models]` in `~/.grow/config.toml`:

```toml
[models]
default = "anthropic/claude-sonnet-4-5"
classifier = "openai/gpt-5-mini"   # omit to use the active conversation model
```

---

## Authorization Order

Every tool call passes through the following gates in strict order:

1. **Root-only control boundary**: Child subagent conversations (`conversation_id != "main"`) are hard-denied root session control tools (`plan_control`, `create_goal`, `update_goal`, `scheduler_create`, `scheduler_delete`, and `worktree_land`), even if the child runs in `always-approve` mode.
2. **`pre_tool_use` hooks**: A hook returning `deny` blocks the call immediately before any rule or mode check. A hook returning `allow` continues to the next gate (see [10-hooks.md](10-hooks.md)).
3. **Host Protected-Path & Worktree Write Fences** (built-in file-edit tools: `write`, `search_replace`, `hashline_edit`, `apply_patch`):
   - **Worktree escape fence**: An isolated worktree subagent can never write outside its assigned `$GROW_HOME/state/worktrees/` checkout.
   - **Unconditional Hard-Deny** (non-bypassable in every mode): `$GROW_HOME/trust.toml`, `$GROW_HOME/bin/`, `$GROW_HOME/cache/`, `$GROW_HOME/logs/`, and `$GROW_HOME/state/` (outside an isolated subagent's own assigned worktree), including symlinks and multi-file `apply_patch` payloads targeting them.
   - **Forced Unified Diff Approval** (non-bypassable even in `always-approve` or `auto`): `$GROW_HOME/config.toml` (validated as legal TOML behind an advisory lock and rolled back atomically on syntax error), `$GROW_HOME/{AGENTS.md,agents/,skills/,hooks/,rules/,logo/}`, and `<cwd>/.grow/**`.
4. **Plan submission gate**: `plan_control(action="submit"|"amend")` always opens the interactive Plan review view so implementation stays gated on human approval (see [19-plan-mode.md](19-plan-mode.md)).
5. **Static `[permissions]` rules (`deny > ask > allow`) & command-argument hazards**:
   - Any matching `deny` rule blocks the call immediately (even in `always-approve`).
   - Any matching `ask` rule forces an interactive confirmation prompt (`nonBypassable = true`, even in `always-approve`).
   - Matching `allow` rules approve the call (subject to shell compound/hazard rules below).
6. **Intrinsically read-only tools & sandbox bash fast-path**:
   - Read-only built-in tools (`read_file`, `hashline_read`, `grep`, `hashline_grep`, `list_dir`, `lsp`, `get_command_output`, `load_skill`, `search_skills`, `get_goal`, `scheduler_list`) and MCP tools advertising `readOnlyHint = true` run without prompting unless matched by a `deny` or `ask` rule.
   - When an OS sandbox profile is active and `[sandbox] auto_allow_bash = true` is set in `~/.grow/config.toml`, shell commands not matched by `deny` or `ask` rules are also allowed.
7. **Session-scoped edit grant & active permission mode**:
   - Choosing **Allow all edits this session** on a root-conversation file edit auto-approves subsequent normal workspace file edits in that session (never leaking to child subagents or protected paths).
   - Otherwise, `always-approve` allows immediately, `auto` runs the Auto safety classifier, and `ask` prompts for user approval with a Unified Diff or highlighted shell preview.

---

## Configuring `[permissions]` Rules

Grow loads static permission rules from three merged sources:

| Scope | Location | Layering behavior |
| ----- | -------- | ----------------- |
| User global | `~/.grow/config.toml` (`$GROW_HOME/config.toml`) | Applies to all workspaces; hot-reloads into live sessions on save |
| Trusted project | `<project>/.grow/config.toml` | `permissions.deny` merges additively (set union) with user `deny`; `allow` and `ask` overlay when the folder is trusted |
| CLI flags | `--allow <RULE>`, `--deny <RULE>` | Repeatable per invocation; enforced for both TUI and headless runs |

### TOML Configuration (`[permissions]`)

Use the plural **`[permissions]`** table with string-array globs:

```toml
[permissions]
mode = "ask"
allow = [
  "Bash(cargo check*)",
  "Bash(cargo test*)",
  "Bash(git status*)",
  "Bash(git diff*)",
]
ask = [
  "Bash(git push*)",
  "Bash(npm publish*)",
]
deny = [
  "Bash(rm -rf /)",
  "Bash(sudo *)",
  "read_file(**/.env)",
  "mcp__prod__delete_*",
]
```

Edits to `[permissions]` in `~/.grow/config.toml` or a trusted `<project>/.grow/config.toml` **hot-reload automatically** into open sessions without restarting Grow.

### CLI Flags

```bash
grow -p "Run checks and summarize failures" \
  --allow 'Bash(cargo test*)' \
  --allow 'Bash(git status*)' \
  --deny 'Bash(rm -rf *)'
```

---

## Rule Matching Reference

Every rule string in `allow`, `ask`, `deny`, `--allow`, or `--deny` uses case-sensitive `WildMatch` glob syntax (`*` matches any character sequence including spaces and `/`; `?` matches any single character) in one of two forms:

1. **Bare tool pattern**: Matches the canonical tool name directly — for example `"Bash"`, `"read_file"`, `"web_fetch"`, `"mcp__linear__*"`, or `"*"`.
2. **Scoped argument pattern (`tool(arg_glob)`)**: Matches both the tool pattern and the extracted primary subject argument:
   - **Shell tools** (`Bash` / `bash` / `run_terminal_command`): matches the `command` string — e.g. `"Bash(cargo test*)"`, `"Bash(git *)"`.
   - **File & search tools** (`read_file`, `hashline_read`, `write`, `search_replace`, `hashline_edit`, `grep`, `list_dir`): matches the target `file_path` / `path` / `target_file` argument — e.g. `"read_file(src/*)"`, `"search_replace(crates/*)"`, `"write(docs/*)"`.
   - **Web fetch** (`web_fetch`): matches the requested `url` string — e.g. `"web_fetch(*)"`.
   - **MCP tools**: Grow v3 registers MCP tools under canonical `mcp__<server>__<tool>` names, so match an entire server with `"mcp__linear__*"` or specific actions with `"mcp__github__create_*"`.

### Shell Compound Commands & Command-Argument Hazards

Grow parses shell commands with `tree-sitter-bash` before applying `Bash(...)` rules:

- **`deny` and `ask` inspect every segment**: If a command chains multiple statements (`&&`, `||`, `;`, `|`, newlines), matching **either** the raw command string **or** any parsed segment triggers `deny` or `ask`. A single denied segment rejects the entire command.
- **Scoped `allow` rules never wave compound injections through**:
  - A scoped wildcard rule like `"Bash(echo *)"` or `"Bash(cargo test*)"` **rejects** commands containing environment-variable overrides (`LD_PRELOAD=...`, `RUSTC_WRAPPER=...`, `BASH_ENV=...`) or file-write redirections (`> file`, `>> file`, `<> file`), while permitting harmless `/dev/null` and `2>&1` sinks.
  - Compound commands (`cmd1 && cmd2`) auto-allow under scoped rules **only** when the script parses cleanly into plain word-only segments and **every** segment matches an `allow` rule.
- **Command-argument hazard detection**: Execution-smuggling flags inside otherwise benign tools — including `rg --pre` / `--hostname-bin`, `find -exec` / `-execdir` / `-ok` / `-delete`, and `git -c core.fsmonitor=...` / `core.sshCommand=...` / `core.pager=...` / `protocol.ext.allow=...` (even when wrapped inside `env`, `timeout`, `nice`, `nohup`, `sudo`, `doas`, `xargs`, `sh -c`, or `eval`) — block wildcard `allow` rules (`Bash(rg *)`, `Bash(find *)`, `Bash(git *)`, `Bash(*)`) so they prompt in `ask` mode and consult the classifier in `auto` mode. Only a bare `"Bash"` allow or an exact non-wildcard `"Bash(rg --pre=pdf2txt foo docs)"` rule grants a hazardous command statically.

---

## Restricting Commands Procedurally with a Hook

Because `deny` always wins over `allow`, static rules express denylists and targeted allowlists rather than procedural "deny every Bash command except X". To enforce a strict procedural allowlist across all modes (including `always-approve`), attach a `pre_tool_use` hook under `~/.grow/hooks/` or `[hooks.pre_tool_use]` in `config.toml`:

```json
{
  "hooks": {
    "pre_tool_use": [
      {
        "matcher": "run_terminal_command",
        "hooks": [
          {
            "type": "command",
            "command": "git-gh-only.sh",
            "timeout": 5
          }
        ]
      }
    ]
  }
}
```

Exit code `2` from a `pre_tool_use` command hook blocks the tool call and feeds stderr/JSON reason back to the model. See [10-hooks.md](10-hooks.md) for complete hook schemas and trust rules.

---

## Managing Permissions in the TUI

- Approval decisions, Unified Diff previews, and Auto classifier block reasons appear inline in the TUI.
- Run `/permission` (`Ctrl+X P`) or `/permission <ask|auto|always-approve>` to switch modes mid-session.
- Run `/extensions` (`Ctrl+L` on most terminals) or `/hooks` to inspect active MCP servers, skills, subagents, and lifecycle hooks.
- Pair `[permissions]` rules with `--sandbox workspace` or `--sandbox strict` (see [18-sandbox.md](18-sandbox.md)) whenever you want OS kernel enforcement underneath tool-level authorization.

---

## See Also

- [Configuration](05-configuration.md) — Unified `config.toml` structure and user-only vs. project layering
- [Hooks](10-hooks.md) — `pre_tool_use` and lifecycle enforcement hooks
- [Headless Mode](14-headless-mode.md) — Non-interactive CLI automation flags
- [Sandbox Mode](18-sandbox.md) — OS-level subprocess filesystem and network isolation
- [Plan Mode](19-plan-mode.md) — Human-approved planning workflow before execution
