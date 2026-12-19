# Sandbox Mode

Sandbox mode restricts what spawned subprocesses (`bash`, lifecycle hooks, stdio MCP servers, and LSP servers) can access on your filesystem and network using OS-level kernel primitives (Seatbelt on macOS, bubblewrap and Landlock on Linux). Inside every sandboxed subprocess, `$GROW_HOME` (`~/.grow`) is mounted strictly **kernel read-only**.

Sandbox mode is off by default.

---

## Quick Start

```bash
# Workspace sandbox (read everywhere, write only to CWD/worktree + temp dirs; $GROW_HOME read-only)
grow --sandbox workspace

# Read-only mode (read everywhere, write only to temp dirs; child network blocked)
grow --sandbox read-only

# Strictest profile (read CWD + $GROW_HOME + system paths, write CWD/worktree + temp dirs, child network blocked)
grow --sandbox strict
```

---

## Built-in Profiles

| Profile               | FS Read                              | FS Write                                 | Child Network | Use Case                 |
| --------------------- | ------------------------------------ | ---------------------------------------- | ------------- | ------------------------ |
| `off` (default)       | Unrestricted                         | Unrestricted                             | Unrestricted  | No OS subprocess sandbox |
| `workspace`           | Everywhere                           | CWD/worktree + `/tmp` + `/var/tmp`       | Allowed       | Everyday development     |
| `devbox`              | Everywhere                           | All top-level dirs except `/data` and `$GROW_HOME` | Allowed | Disposable dev VMs       |
| `read-only`           | Everywhere                           | `/tmp` + `/var/tmp`                      | Blocked       | Exploration, code review |
| `strict`              | CWD + `$GROW_HOME` + system paths    | CWD/worktree + `/tmp` + `/var/tmp`       | Blocked       | Untrusted repositories   |

To block specific files (such as `.env` or credential files) on top of a built-in profile, define a [custom profile](#custom-profiles) with a `deny` list — it is kernel-enforced (read + write/rename) and supports glob patterns like `**/*.pem`.

### Profile Details

**workspace** -- Recommended for everyday development. Subprocesses (`bash`, hooks, MCP, LSP) can read files on the system, can write only to the active session workspace (or an isolated subagent's assigned worktree and its linked `git-common-dir`) and `/tmp` + `/var/tmp`, and receive `$GROW_HOME` strictly **kernel read-only**. Network access remains enabled for child commands as well as in-process tools (`web_fetch`, MCP HTTP).

**devbox** -- Reserved built-in profile for disposable development VMs. Subprocesses can read everywhere and write to top-level directories except `/data`, `$GROW_HOME`, and virtual filesystems (`/proc`, `/sys`, `/dev`). Network access is allowed. `--sandbox devbox` always runs the built-in profile, shadowing any `[sandbox.profiles.devbox]` defined in `config.toml`.

**read-only** -- Use when you want the agent to inspect or audit code without modifying project files. Subprocesses can read files, can write only to `/tmp` and `/var/tmp` (never the workspace or `$GROW_HOME`), and have child-process network access blocked on both macOS and Linux.

**strict** -- The most restrictive profile, designed for untrusted code. Subprocesses can read only the workspace, `$GROW_HOME`, and essential system paths, can write only to the workspace (or assigned worktree) and `/tmp` + `/var/tmp`, and have child-process network access blocked on both macOS and Linux.

### `$GROW_HOME` and Global Hook Write Protection

Under `workspace`, `read-only`, and `strict` (and custom profiles extending them), the host `grow` process writes session journals under `$GROW_HOME/state/`, while the kernel **write-denies** `$GROW_HOME` and user-global hook targets for all spawned subprocesses (keeping them readable):

- `~/.grow/` (`$GROW_HOME`, including `config.toml`, `trust.toml`, `skills/`, `agents/`, `rules/`, `state/`, `bin/`)
- `~/.grow/hooks/` and `~/.grow/hooks-paths`
- Absolute targets listed in `hooks-paths` (relative lines are ignored; missing targets or symlinked `$GROW_HOME` / `hooks-paths` components refuse sandbox startup fail-closed)

Existing parent directories of protected paths are pinned against rename bypasses, and on Linux nested user namespaces are disabled inside `bubblewrap` so mount binds cannot be rearranged.

---

## Custom Profiles

Define custom sandbox profiles under `[sandbox.profiles.<name>]` in `~/.grow/config.toml` (global) or trusted `.grow/config.toml` (project, additive-only for new profile names):

```toml
[sandbox]
profile = "project"
# Optional: skip interactive Ask prompts for bash commands while an OS sandbox profile is active
auto_allow_bash = false

[sandbox.profiles.project]
extends = "workspace"
restrict_network = true

# Additional read-only paths
read_only = ["/data"]

# Additional writable paths
read_write = ["/tmp/scratch"]

# Kernel-enforced deny paths or globs (blocks both reading and writing/renaming)
deny = ["/data/shared-secrets", "**/.env", "**/*.pem"]
```

Run with the custom profile:

```bash
grow --sandbox project
```

Security layering rules:
- `[sandbox].profile` and `[sandbox].auto_allow_bash` are **user-only** keys: a project `.grow/config.toml` cannot disable your active sandbox or turn on `auto_allow_bash`.
- A project `.grow/config.toml` can only add new custom profile names under `[sandbox.profiles.<name>]`; it cannot redefine a user profile of the same name or shadow any built-in profile (`off`, `workspace`, `devbox`, `read-only`, `strict`).

### Custom Profile Fields

| Field              | Type     | Description                                          |
| ------------------ | -------- | ---------------------------------------------------- |
| `extends`          | String   | Base built-in profile (`workspace`, `devbox`, `read-only`, `strict`). Defaults to `workspace` |
| `restrict_network` | Boolean  | Block network access for spawned child processes     |
| `read_only`        | String[] | Additional read-only paths                           |
| `read_write`       | String[] | Additional read-write paths                          |
| `deny`             | String[] | Paths or globs to kernel-deny (read + write/rename). Entries containing `*`, `?`, or `[` are globs |

> **Note on `deny` and globs:** Non-empty `deny` entries are kernel-enforced (Seatbelt regexes on macOS; `bubblewrap` bind-overs on Linux). Supported gitignore-style globs are `*`, `?`, `**`, and `[abc]` / `[!a]` / `[^a]`. Brace alternation (`{a,b}`) and POSIX classes (`[[:...:]]`) are rejected fail-closed on both platforms so macOS and Linux never interpret a policy differently. On macOS, Seatbelt evaluates globs dynamically at runtime (covering files created after launch); on Linux, globs expand against files present at subprocess launch (use exact directory or file paths for anything that must cover newly created files on Linux).

---

## How It Works

At startup, Grow resolves the requested sandbox profile (`--sandbox`, `GROW_SANDBOX`, or `[sandbox].profile` in `$GROW_HOME/config.toml`) and installs the subprocess sandbox policy **fail-closed**:

- **Host process vs. subprocesses**: The host `grow` process remains unconfined so it can write Solaris session journals under `$GROW_HOME/state/` and communicate with configured LLM providers over HTTPS. Every spawned child process (`bash` / `run_terminal_command`, hooks, stdio MCP servers, LSP servers) is wrapped in the OS kernel sandbox for its effective working directory (or assigned isolated worktree), with `$GROW_HOME` strictly kernel read-only.
- **In-process file tools**: Grow's built-in file tools (`read_file`, `write`, `search_replace`, `hashline_edit`, `apply_patch`) run in-process under Grow's permission rules, worktree write fence, and non-bypassable Host Protected-Path Gate (`$GROW_HOME/trust.toml`, `bin/`, `cache/`, `logs/`, and `state/` are hard-denied; `$GROW_HOME/config.toml`, global extensions, and `<cwd>/.grow/**` always require explicit Unified Diff approval).
- **Fail-closed startup**: If a configured profile name is invalid, unknown, malformed in `[sandbox.profiles.<name>]`, or cannot be enforced by the host kernel (for example missing `bubblewrap` on Linux when `deny` or read-only mounts require it), Grow prints an error and exits non-zero (`refusing to start`) rather than silently downgrading to `off`.

---

## Resuming Sessions

The sandbox profile a session starts with is recorded in the session manifest and fixed for the life of that session:

- Resuming without `--sandbox` automatically restores the session's saved sandbox profile.
- Passing `--sandbox <profile>` matching the saved profile succeeds.
- Passing `--sandbox <profile>` differing from the saved profile is **refused with an error** so resuming cannot silently widen or break a session's isolation boundary. Start a new session (or fork) to switch profiles.

Profile resolution order for a **new** session:

1. Explicit `--sandbox <profile>` CLI flag or `GROW_SANDBOX` environment variable
2. `[sandbox] profile` in `$GROW_HOME/config.toml`
3. `off`

---

## Platform Support and Network Restrictions

| Platform | Mechanism                | Notes                                                        |
| -------- | ------------------------ | ------------------------------------------------------------ |
| macOS    | Seatbelt (`sandbox-exec`)| Kernel FS + dynamic glob `deny` + child-process network block |
| Linux    | `bubblewrap` + Landlock  | Mount-namespace read-only/deny binds + Landlock FS + network namespace isolation |

When `restrict_network` is active (`read-only`, `strict`, or a custom profile with `restrict_network = true`), spawned child processes (`curl`, `wget`, `npm install`, package managers, scripts) cannot open network connections on either macOS or Linux, while the host `grow` process retains network access for LLM API requests and `web_fetch` (unless `web_fetch` is disabled or denied by `[permissions]`).

---

## Event Logging

Sandbox lifecycle events and policy diagnostics are logged locally to `~/.grow/logs/sandbox-events.jsonl` (`$GROW_HOME/logs/sandbox-events.jsonl`).

---

## When to Use Sandbox Mode

- **Use `workspace`** for daily development when you want kernel assurance that shell scripts, build tools, hooks, and MCP subprocesses cannot mutate files outside your project or tamper with `~/.grow/`.
- **Add a custom profile with `deny`** when you want kernel-enforced read/write blocking on sensitive paths (`.env`, `**/*.pem`, `~/.ssh`) across `bash` and all subprocesses.
- **Use `read-only` or `strict`** when auditing unfamiliar or untrusted repositories where child commands must not phone home over the network.
