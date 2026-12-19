# Subagents

Subagents are child conversations running inside the same durable session volume for parallel research, isolated implementation, or verification. Each child conversation has its own context window, system role profile, model/effort binding, tool allowlist, and optional isolated git worktree.

Subagents are enabled by default unless `--no-subagents` is passed on the CLI.

## Agent Definitions

Child profiles are built from Agent Markdown files discovered in `.grow/agents/**/*.md` (project scope) and `~/.grow/agents/**/*.md` (user scope), alongside Grow's built-in profiles:

| Profile ID | Purpose | Default Retention & Isolation |
| --- | --- | --- |
| `explore` | Fast read-only codebase search and inspection | Read-only, `ephemeral` (auto-closes when its turn completes) |
| `general-purpose` / `coder` | Full read/write coding and verification | Read-write, `persistent` (isolated git worktree when configured) |
| `browser-use` | Web inspection using tools enabled in the session | Scoped to configured browser/fetch tools |

Project definitions shadow built-in definitions of the same name (`Project > BuiltIn > User`). Nested files normalize `/` to `__` in their Solaris profile ID (for example, `.grow/agents/review/security.md` becomes profile `review__security`). Open `/config-agents` in the TUI to inspect discovered definitions.

## Conversation Orchestration Primitives

The primary agent coordinates child conversations through Solaris conversation tools:

| Tool | Purpose |
| --- | --- |
| `conversation_spawn` | Create a child conversation (`profile`, optional `prompt`, `model`, `effort`, `retention`) |
| `conversation_delegate` | Assign a tracked follow-up turn (`targetId`, `prompt`, optional `artifactRefs`) to an existing non-closed child |
| `conversation_observe` | Inspect status/output or wait for convergence (`conversationIds`, `wait: true`, optional `timeoutMs`) |
| `conversation_configure` | Update a descendant's `model` and/or `effort` (`effort: null` clears effort) |
| `conversation_ask` | Ask a non-intrusive read-only sideband question against a child's committed state (works even after the child is `closed`) |
| `conversation_send` | Deliver a steering/follow-up message to an open child (`acceptsSend: true`, optional `autoWake`) |
| `conversation_cancel` | Cancel an active turn in a child conversation without destroying the child |
| `conversation_terminate` | Permanently close a finished `persistent` child conversation and reclaim its open-child slot |
| `worktree_land` | Inspect (`action: "diff"`), apply (`action: "apply"`), or discard (`action: "discard"`) an isolated child's git worktree |

### Retention: `ephemeral` vs `persistent`

- Read-only profiles such as `explore` default to `ephemeral` retention and automatically close when their turn finishes, immediately freeing concurrency slots. Pass `retention: "persistent"` on `conversation_spawn` if multi-turn follow-up via `conversation_delegate` or `conversation_send` will be needed.
- Read-write profiles default to `persistent` retention so the parent can review diffs, send follow-up instructions, land worktree changes with `worktree_land`, and then call `conversation_terminate`.

### Model and Effort Selection

On `conversation_spawn`:
- Omit `model` and `effort` to inherit the parent conversation's live binding (or `[models].subagent` when configured).
- Pass an explicit `provider/model` key from the configured catalog to route a child to a different model; pass `model` explicitly whenever setting `effort` on a non-default model.
- Use `conversation_configure(targetId, model?, effort?)` to adjust a child later (applied immediately if `idle`/`paused`, or queued for the next safe step boundary if `active`).

## Worktree Isolation and Landing

Enable worktree isolation globally in `~/.grow/config.toml` (or `GROW_SUBAGENT_WORKTREE=1`), or per Agent definition via `isolation: worktree` in frontmatter:

```toml
[subagents]
permission_mode = "auto"       # auto | ask | always-approve (user-only)
isolate_worktrees = true
```

When a writable child runs in an isolated git worktree under `$GROW_HOME/state/worktrees/sessions/`:
1. Workspace file writes inside the child are confined to its assigned worktree (reading external skill companion files by absolute path remains permitted).
2. The child never auto-merges into your main checkout.
3. In Orchestrator or Normal mode, the parent inspects the diff with `worktree_land(action="diff", conversation_id=...)`, applies clean changes serially with `worktree_land(action="apply", conversation_id=...)` (or discards with `action="discard"`), and then retires the child with `conversation_terminate`.

## Permissions and Configuration

```toml
[models]
subagent = "deepseek/deepseek-chat"   # optional default model for child conversations

[subagents]
permission_mode = "auto"              # auto | ask | always-approve
isolate_worktrees = false

[subagents.toggle]
explore = true
general-purpose = true
browser-use = true
```

- `[subagents].permission_mode` controls how non-read-only tool calls inside child conversations are authorized (`auto` runs static `[permissions]` rules + the Auto safety classifier; `ask` routes prompts to the TUI approval queue; `always-approve` approves calls not blocked by static `deny` rules or hooks).
- Root-only session control tools (`worktree_land`, `create_goal`, `update_goal`, `plan_control`, `scheduler_create`, `scheduler_delete`) are never exposed to child conversations.

## TUI Inspection and Debugging

- Press `Ctrl+G` (or run `/tasks`) to toggle the Tasks pane showing active and completed child conversations and background shell tasks.
- Select a child conversation row and press `Enter` to open its full transcript view; press `Esc` or `q` to return to the parent conversation.
- Run `/trajectory` to inspect the live session journal and conversation tree in the local Trajectory viewer, or `grow export <session-id>` to export the root and `subagents/<child-id>/transcript.md` tree.
