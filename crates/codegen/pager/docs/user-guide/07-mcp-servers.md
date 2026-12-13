# MCP Servers

MCP (Model Context Protocol) servers extend Grow with external tool integrations. They let Grow discover and call tools from compatible MCP services. MCP multi-round Form/URL interaction is deferred in 2.4.0; ordinary tool connectivity does not imply support for that flow.

---

## What Are MCP Servers?

An MCP server is a process that exposes tools to Grow over a standardized protocol. When you configure an MCP server, its tools become available to the model alongside Grow's built-in tools. The model can discover and call these tools during a session.

For example, a GitHub MCP server might expose tools like `create_issue`, `list_pull_requests`, and `search_code`. A database server might expose `query`, `list_tables`, and `describe_schema`.

See the [MCP specification](https://modelcontextprotocol.io) for protocol details.

---

## Configuration

MCP servers are configured in `~/.grow/config.toml` under `[mcp_servers.<name>]` sections.

To share MCP server definitions within a repository, put them in that repository's
`.grow/config.toml`.

### stdio Transport (Local Process)

Grow spawns a local process and communicates over stdin/stdout:

```toml
[mcp_servers.my-server]
command = "/path/to/server"           # Server executable
args = ["--flag", "value"]            # Command arguments
env = { API_KEY = "sk-..." }          # Environment variables
enabled = true                        # Enable or disable the server (default: true)
max_access = "all"                    # trust-domain RWX ceiling; defaults to all
startup_timeout_sec = 30              # Server startup timeout, seconds (default: 30)
tool_timeout_sec = 6000               # Per-tool-call timeout fallback, seconds (default: 6000)
tool_timeouts = { slow_op = 120 }     # Per-tool timeout overrides, seconds
```

`max_access` is server-wide and defaults conservatively to `"all"`. A remote
query normally uses `"read_write"`: it emits a request and observes a response.
Use that narrower mask only when every exposed tool is query-only; split mixed
query/mutation servers. Plan mode uses the same trust-domain declaration.

> **Global startup-timeout override:** instead of setting `startup_timeout_sec`
> per server, you can change the default for all servers via the `MCP_TIMEOUT`
> environment variable (milliseconds, compatible with Claude Code) or
> `GROW_MCP_STARTUP_TIMEOUT_SECS` (seconds). A per-server `startup_timeout_sec`
> still takes precedence over both. Cold-start `npx`/`uvx` servers that download
> packages on first launch often need this; the default is 30s.
>
> **MCP tool-result size cap:** large MCP / `use_tool` results are truncated
> inline (full payload spilled under the session `mcp/` folder). Default is
> **20_000 bytes**. Override via:
>
> - env `GROW_MAX_MCP_OUTPUT_BYTES` or `MAX_MCP_OUTPUT_BYTES` (bytes; Grow-native
>   wins if both set; Claude-style name, but we bound by **bytes** not tokens)
> - `config.toml` — user-level (`~/.grow/config.toml`) **or repo-level**
>   (`.grow/config.toml` anywhere on the cwd → git-root chain; the deepest
>   file wins, and the repo value applies only once the folder is trusted):
>
> ```toml
> [mcp]
> max_output_bytes = 40000
> ```
>
> Precedence: env > repo `.grow/config.toml` > global `$GROW_HOME/config.toml` > default.
> Repo edits apply to running sessions in that directory via config hot-reload.

### HTTP/SSE Transport (Remote Server)

For remote MCP servers accessible over HTTP:

```toml
[mcp_servers.remote-api]
url = "https://mcp.example.com/api"
headers = { "Authorization" = "Bearer token" }
```

### Streamable HTTP with Session ID

```toml
[mcp_servers.my-streamable-server]
url = "https://mcp.example.com/api/mcp"
headers = { "x-mcp-session-id" = "{{session_id}}" }
```

---

## CLI Management

Manage MCP servers from the command line without editing config files:

```bash
# List configured MCP servers
grow mcp list
grow mcp list --json          # Machine-readable output

# Add a stdio server. Everything after -- is the server command, so flags
# like -y reach the server instead of being parsed by grow.
grow mcp add filesystem -- npx -y @modelcontextprotocol/server-filesystem /path/to/dir

# Add a stdio server with environment variables (-e is repeatable)
grow mcp add postgres -e DATABASE_URL=postgres://localhost/mydb -- npx -y @modelcontextprotocol/server-postgres

# Add a remote HTTP server
grow mcp add --transport http sentry https://mcp.sentry.dev/mcp

# Add a remote server with an authentication header (--header is repeatable)
grow mcp add --transport http api https://mcp.example.com/mcp --header "Authorization: Bearer YOUR_TOKEN"

# Add a remote SSE server
grow mcp add --transport sse linear https://mcp.linear.app/sse

# Remove a server
grow mcp remove github

# Enable or disable a configured or plugin-provided server
grow mcp enable github
grow mcp disable github

# Diagnose a server's configuration and connectivity
grow mcp doctor               # Check every configured server
grow mcp doctor github        # Check one server
grow mcp doctor --json        # Machine-readable output
```

Doctor opens a fresh connection. For HTTP and SSE servers, `HTTP client created` confirms local setup. For stdio servers, `stdio process spawned` confirms the local process started. The next check reports the MCP handshake and negotiated protocol. The final check reports the tool count after all `tools/list` pages arrive.

The handshake uses `startup_timeout_sec`. Tool discovery uses the time remaining in the session initialization budget (twice the startup timeout plus five seconds). A timeout names the unfinished stage. Text and JSON use the same checks. Doctor exits with status 1 if any checked server fails, and 0 if all pass. To capture the exit status in a script, run doctor directly.

The transport defaults to `stdio`; pass `--transport http` or `--transport sse` for remote servers.

By default `grow mcp add` writes to `~/.grow/config.toml` (`--scope user`). Use `--scope project` to write to `.grow/config.toml` in the current directory instead, which can be committed and shared with your team (see [Project-Scoped MCP Servers](#project-scoped-mcp-servers)). Header and environment variable values are stored verbatim, so reference secrets as `${VAR}` instead of pasting them into a committed project config (see [Example Configurations](#example-configurations)). `grow mcp list` shows servers from both scopes, marking project-scoped ones with `(project)` and disabled ones with `(disabled)`.

`grow mcp remove` searches both scopes and exits 0 after removing the server. It exits 1 when the name is not found, or when the name is defined in both user and project scope — pass `--scope` to say which one to remove.

`grow mcp enable` / `disable` persist the personal on/off state to user `~/.grow/config.toml` (`disabled_mcp_servers`, and `[mcp_servers.<name>].enabled` when that entry exists). Scope:

- **Known names:** user/project Grow TOML, names already on the disabled list, and plugin MCP servers (same discovery as doctor/`/mcps`).
- **Enable only:** if the cwd-nearest project definition has sticky `enabled = false`, that single key is cleared (comments preserved); disable never rewrites project configs.
- **Idempotent:** repeated enable/disable requests are no-ops; unknown names exit 1.

Breaking changes from earlier releases: `--env` now takes one `KEY=value` per flag (use `-e A=1 -e B=2`, not `--env A=1 B=2`), and server names may only contain letters, numbers, hyphens, and underscores.

---

## Project-Scoped MCP Servers

MCP servers can be configured per-project by placing a `.grow/config.toml` in your repository:

```
my-project/
  .grow/
    config.toml
  src/
  ...
```

```toml
# .grow/config.toml
[mcp_servers.linear]
url = "https://mcp.linear.app/mcp"
enabled = true
```

When a server exposes a native HTTP/SSE endpoint, prefer the `url` form over wrapping it in a stdio proxy such as `npx mcp-remote <url>`. The native form avoids an extra subprocess per session. Configure any required credentials explicitly as headers or through `bearer_token_env_var`.

Grow walks from the current directory up to the git repo root, loading `.grow/config.toml` at each level:

| Location | Scope | Priority |
|----------|-------|----------|
| `~/.grow/config.toml` | All projects | Lowest |
| `<repo-root>/.grow/config.toml` | This repository | Medium |
| `<cwd>/.grow/config.toml` | Current directory | Highest |

If a project defines a server with the same name as a global one, the project version replaces it entirely (fields are not merged).

Project-scoped files contribute `[mcp_servers]`, `[plugins]`, `[permission]`, and `[mcp] max_output_bytes`. Grow reads every other config section only from `$GROW_HOME/config.toml`.

---

## Tool Naming

MCP tools are namespaced with the server name to avoid collisions:

- Server `filesystem` with tool `read_file` becomes `filesystem__read_file`
- Server `github` with tool `create_issue` becomes `github__create_issue`

---

## Toggle Servers at Runtime

You can enable or disable MCP servers without restarting Grow (TUI `/mcps` or CLI — see [CLI Management](#cli-management)).

### The /mcps Modal

Open the MCP servers modal in the TUI:

- Run `/mcps` as a slash command
- Or press `Ctrl+L` (non–VS Code family) and navigate to the MCP Servers tab; on VS Code family use `/plugins` or `/mcp` and open the MCP Servers tab

From the modal you can:

- See each server's source, enabled state, and tool count
- Enable or disable a server with `Space`
- Expand a server to view the tools it provides
- Refresh the list with `r` after you edit `config.toml`
- Add a server with `a`, or remove a local server with `x` (the modal asks for confirmation; press lowercase `y` to remove, or any other key to cancel)

### Tool Discovery

Grow shows the model a short catalog of eligible tools. For a large catalog, the model sees the tool count for each server group. The model can then use `search_tools` in two ways.

- **Find tools.** `{"query":"notes","group":"mcp:docs"}` searches the docs group. The result lists a page of `tools`, the full `totalMatched` count and any `admitted` names. A description match or an ambiguous short name leaves the tool inactive. An exact full name or a unique exact short name in scope activates the tool.
- **Activate tools.** `{"names":["mcp__docs__open","mcp__docs__save"]}` selects known names in one request. If any name is unavailable, the entire request fails.

To check several names on one server, use its exact group ID and a space-separated query such as `{"group":"mcp:docs","query":"open_file list_files save_file","limit":20}`. Compare the returned names. If `totalMatched` exceeds the page size, search again only for unresolved names. A wildcard lists at most 20 tools. If the server is missing from the catalog and the lookup returns nothing, check `/mcps` for its connection status before trying more names.

The next model request includes the selected definitions. The model can call each tool directly by its full name. Normal permission checks apply when it runs.

---

## Example Configurations

Use the `url` form for hosted MCP servers and the `command` / `args` form for local stdio tools.

### Native HTTP with BYOK

For hosted, internal, or self-hosted servers, set the required authorization header explicitly:

```toml
[mcp_servers.internal-tools]
url = "https://mcp.internal.example.com/mcp"
enabled = true

[mcp_servers.internal-tools.headers]
Authorization = "Bearer <token>"
```

To avoid putting secrets in the config file, reference an environment variable with `${VAR}` (or `${VAR:-default}`). Grow expands string fields in `[mcp_servers.*]` — `url`, `command`, `args`, and the values in `env` and `headers` — at load time:

```toml
[mcp_servers.internal-tools]
url = "https://mcp.internal.example.com/mcp"
enabled = true
headers = { "Authorization" = "Bearer ${INTERNAL_MCP_TOKEN}" }
```

### Local stdio

Use stdio for tools that must run locally (filesystem access, local databases, in-house servers).

```toml
# Filesystem access scoped to a directory
[mcp_servers.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/path/to/allowed/directory"]

# Local Postgres
[mcp_servers.postgres]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-postgres", "postgresql://user:pass@localhost/db"]

# Custom server with a longer startup timeout and tuned per-tool timeouts
[mcp_servers.my-tools]
command = "/usr/local/bin/my-mcp-server"
args = ["--config", "/etc/my-mcp.json"]
startup_timeout_sec = 30
tool_timeout_sec = 120
tool_timeouts = { slow_analysis = 300, quick_lookup = 10 }
```

On Windows, npm installs launchers like `npx`, `npm`, `pnpm`, and `yarn` as `.cmd` batch shims (there is no `npx.exe`). Grow resolves a bare `command` such as `npx` to its real launcher path on `PATH` (honoring `PATHEXT`) before spawning, so these work without manually wrapping them in `cmd /c`. A `command` given as an absolute path or one containing a path separator is used as-is.

---

## Available MCP Servers

A partial list of MCP servers you can configure with the `url` or `command` forms shown above. Confirm the current endpoint or package name with each provider before use:

| Server | Transport | Endpoint / Package |
|--------|-----------|--------------------|
| Filesystem | stdio | `@modelcontextprotocol/server-filesystem` |
| Git | stdio | `@modelcontextprotocol/server-git` |
| GitHub | stdio | `@modelcontextprotocol/server-github` |
| GitLab | stdio | `@modelcontextprotocol/server-gitlab` |
| PostgreSQL | stdio | `@modelcontextprotocol/server-postgres` |
| SQLite | stdio | `@modelcontextprotocol/server-sqlite` |
| Puppeteer | stdio | `@modelcontextprotocol/server-puppeteer` |

See the [MCP Server Registry](https://github.com/modelcontextprotocol/servers) for the full list of community servers and the [MCP specification](https://modelcontextprotocol.io) for protocol details.

---

## Subagents and MCP

A subagent searches its own eligible catalog. A parent's tool selection applies only to that conversation. See [MCP inheritance](16-subagents.md#mcp-inheritance) for how the parent limits a child's catalog.

If a child cannot find a tool, check that the server is connected and enabled, that the agent's `mcpInheritance` includes the server, and that the search uses the correct group. A nonempty `tools` page with an empty `admitted` list means the model found candidates and still needs to select one.

---

## Live configuration and uncertain results

Applicable trusted configuration changes refresh the live server catalog, disabled-tool filters, timeout policy, and metadata without restarting the session. Project refresh follows the session's actual working directory and configured project watching. An already-admitted call keeps its original deadline; later policy changes apply to new calls. Child sessions retain their inherited capability ceiling.

If a tool call loses its transport or times out, its external effects may already have occurred. Grow reports that uncertainty and does not automatically resend the original call. Connection recovery may prepare a later independent invocation; inspect the service's state before deciding to repeat work. See the [MCP recovery contract](../../../../../openspec/specs/extension-runtime/spec.md#requirement-uncertain-mcp-tool-calls-are-never-automatically-replayed).

---

## Troubleshooting

### Server Not Starting

```bash
# Test the server command manually
npx -y @modelcontextprotocol/server-filesystem /path

# Increase startup timeout
# In config.toml:
[mcp_servers.filesystem]
startup_timeout_sec = 30
```

For stdio servers, Grow captures the process's standard error to `~/.grow/logs/mcp/<server>.stderr.log`, truncated on each launch. Check this file when a server starts but fails to handshake:

```bash
tail -f ~/.grow/logs/mcp/filesystem.stderr.log
```

### Viewing Server Status

Use `grow inspect` to see all loaded MCP servers and their sources:

```bash
grow inspect          # Human-readable
grow inspect --json   # Machine-readable
```

### Debug Logging

```bash
RUST_LOG=debug GROW_LOG_FILE=/tmp/grow.log grow
tail -f /tmp/grow.log
```

Look for log entries containing `mcp` to trace server startup, tool discovery, and tool call execution.
