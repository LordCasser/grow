# Session Management

Grow saves every conversation to disk automatically. Whether you work in the TUI or in headless mode, Grow records the exchange as a session. You can resume, fork, rewind, inspect, export, replay, or compact it. This document describes how to manage sessions.

---

## What Sessions Are

A session is a persistent conversation volume with full causal history. It includes:

- All user prompts and agent responses
- Tool calls and their results
- Task board (`task_board`) and Plan/Goal state
- Conversation timeline branches for `/rewind`
- Token usage and turn counts
- Child subagent conversations (`conversation_*`)

Sessions are identified by a unique session ID (a UUIDv7 when Grow generates it; a client may supply its own UUID for a new session with `-s`) and stored on disk under `~/.grow/state/sessions/`. Set `GROW_HOME` to override the base directory; when it is unset, Grow uses `~/.grow`.

---

## Storage Layout

Grow v3 stores each session in a flat directory under `$GROW_HOME/state/sessions/<session-id>/` as a pure Solaris Schema v8 session volume, while keeping host-owned tool runtime files separate under `$GROW_HOME/state/session-files/<session-id>/`:

```
~/.grow/state/sessions/<session-id>/
  journal.jsonl             # authoritative append-only Solaris Schema v8 event journal
  artifacts/                # immutable content-addressed blobs (compaction, tool outputs, plans)
  index/manifest.json       # materialized session metadata & conversation tree summary
  .lock                     # advisory single-writer lock for active sessions

~/.grow/state/session-files/<session-id>/
  resources.json            # host tool-runtime state (scheduler, background task registry)
```

`journal.jsonl` is the single authoritative ledger used to recover model context, lifecycle state, compaction anchors, and timeline branches. `index/manifest.json` caches workspace metadata, title projection, timestamps, active model, sandbox profile, and conversation summaries so `/resume` and `grow sessions list` stay fast without scanning every journal; it can be rebuilt from `journal.jsonl`.

Child subagent conversations spawned via `conversation_spawn` live inside the same `$GROW_HOME/state/sessions/<session-id>/` volume as their parent conversation rather than creating separate top-level session directories. Host tool state under `state/session-files/<session-id>/` stays isolated from the engine volume.

---

## Starting and Ending Sessions

### New Session

The TUI creates a new session each time you launch. To explicitly start fresh mid-session:

```
/new
```

This clears the current context and begins a new conversation.

### Exit

Request session suspension and quit Grow:

```
/quit
```

In the TUI, the default keyboard gesture is `Ctrl+D` twice within one second. The first press arms confirmation; the second closes the active session cleanly and exits. `Ctrl+C` keeps its input-clearing and current-turn cancellation behavior and never exits.

To leave the current session but stay in Grow, use `/home` to return to the welcome screen, or `/dashboard` (`Ctrl+\`) to open the Agent Dashboard.

### Suspension and Recovery

A confirmed exit or update restart preserves the session ID, child conversation histories, task board items, Plan state, and Goal state in `journal.jsonl`. Resuming restores the conversation state and confirmed Behavior/Plan phase without automatically restarting a paused Goal or bypassing a pending user/permission prompt.

When a paused Goal is ready to continue after resume, run:

```
/goal resume
```

Open Tasks with `Ctrl+G` to inspect active or completed background commands, monitors, `/loop` schedules, and child subagent conversations.

### Delete the Current Session

```
/delete
```

Confirms, then permanently removes the session history and returns to the welcome screen. From `/resume` or the welcome session list, press `d` then `y`. On the [Agent Dashboard](23-dashboard.md), select the session, press `Ctrl+X`, then `D`, and confirm with `Y`. `N` / `Esc` cancels.

---

## Resuming Sessions

### From the TUI

Use `/resume` to browse and resume previous sessions:

```
/resume
```

This opens a session picker that lists recent sessions for the current workspace. Typing in the picker filters by title and searches conversation content; press `Ctrl+/` to trigger full-text search immediately.

To switch between, inspect, or manage active sessions and child subagent conversations, use `/dashboard` (`Ctrl+\`).

### From the Command Line

Resume a specific session by ID or title:

```bash
grow --resume <session-id-or-title>
```

A value that is not a UUID is matched against session titles for the current directory only, ignoring letter case — handy after `/rename`. If several sessions share the title, a single manually renamed session wins over auto-generated duplicates; otherwise the command errors and lists the matching IDs. UUID-shaped values are always treated as session IDs, never titles. Resuming by explicit session ID works from any directory and runs in the session's original working directory (`--cwd` does not relocate an existing session). Scripts should prefer IDs.

Run `grow --resume` without a value (or `grow -c` / `grow --continue`) to resume the most recent session for the current directory.

### From the Welcome Screen

When you launch `grow`, press `Ctrl+S` on the welcome screen to open the session picker for the current directory.

---

## Forking and Renaming Sessions

### Fork

Branch the current session into an independent session starting from a copy of the conversation history:

```
/fork [--worktree|--no-worktree] [directive]
```

Pass an optional `directive` to set the new session's first prompt. Use `--worktree` or `--no-worktree` to choose whether the fork runs in a new git worktree; omit both to follow your configured worktree hint or be asked.

### Rename

Rename the current session's title:

```
/rename <title>
```

---

## The /rewind Command

`/rewind` branches the conversation timeline back to an earlier user prompt so you can steer the conversation in a different direction.

```
/rewind
```

When you run `/rewind` (or press **Esc Esc** within 800ms while idle with an empty prompt and conversation messages), Grow:

1. Lists the recorded rewind points in the current conversation (one per user prompt)
2. Lets you select which prompt to rewind back to
3. Branches the Solaris conversation timeline back to the state immediately before that prompt
4. Restores that prompt's text into the composer so you can edit and re-submit it

**Important:** `/rewind` rewinds the **conversation timeline only** — it leaves all workspace files on disk untouched. If tools already modified files after that prompt and you want to revert those file changes as well, use `git` (for example `git diff`, `git restore`, or `git checkout`).

---

## The /compact Command

`/compact` compresses older conversation history to free context window space. Use it in long sessions where early tool outputs are no longer needed verbatim.

```
/compact
/compact [context]
```

The optional `context` argument lets you tell the compactor what details to prioritize in the summary.

Compaction never deletes history from disk. Grow preserves recent turns verbatim and replaces older closed spans with a structured `<compacted_context>` anchor containing a summary, preserved artifact references, and a proportional `<unit_spine>` index (configurable via `[recall]` in `config.toml`). Whenever exact historical details are needed, the agent calls the deterministic, local, read-only `recall_context` tool in three modes — keyword search (`query` with pagination `cursor`), unit range inspection (`startUnitId` / `endUnitId`), or lossless UTF-8 byte slicing (`messageIndex` / `callId` / `offset`) — with zero extra LLM calls and bounded page budgets (`[recall].max_page_bytes`). Original events remain immutable in `journal.jsonl`.

### Auto-Compact

Grow automatically compacts the conversation when context usage approaches your configured model `context_window`.

---

## The /info and /session-info Commands

View details about the current session:

```
/info
/session-info
```

This shows:

- Session title (when set)
- Grow version
- Session ID
- Working directory
- Active model and API backend
- Active sandbox profile (when enabled)
- Context window usage and cumulative token breakdown

In fullscreen and inline modes `/info` (alias `/session-info`) opens the tabbed session info modal (`Esc` closes it; click a row to copy its value). Minimal mode prints the summary inline.

---

## Headless Session Management

In headless mode, manage sessions through command-line flags:

```bash
# New session each time (default)
grow -p "Hello"

# Resume an existing session by ID or title (errors if it does not exist)
grow -p "Continue where we left off" -r <session-id-or-title>

# Continue the most recent session in the current directory
grow -p "What were we doing?" -c
```

Use `-s`/`--session-id` only to **create** a new session with a **UUID** (errors if the value is not a UUID or already exists). Combine `-s` with `-r`/`-c` only when also passing `--fork-session` to fork history into a new UUID.

To read the session ID back in scripts, request JSON output:

```bash
grow -p "Hello" --output-format json | jq -r '.sessionId'
```

---

## The grow sessions Subcommand

List or search local sessions from the command line:

```bash
# List recent sessions for the current directory
grow sessions list

# Limit the number of results (default 20)
grow sessions list --limit 50

# Search local sessions by keyword (matches titles and conversation prompts)
grow sessions search "rate limit"
```

`grow sessions list` shows local sessions for the current working directory, including session ID, timestamps, and title/summary from `index/manifest.json`. `grow sessions search` searches local session manifests and journals on disk.

---

## Worktree Sessions

When working with session forks, `grow -w`, or isolated `coder` subagents (`[subagents] isolate_worktrees = true`), Grow manages isolated git worktrees under `$GROW_HOME/state/worktrees/` (`sessions/`, `pool/`, and `state/worktrees.db`). Each worktree has its own checkout so concurrent file edits do not collide.

- **CLI worktrees**: Start or resume in a worktree with `grow -w` / `grow -w -r <session-id>`, and inspect or clean up worktrees via `grow worktree`.
- **Isolated subagent worktrees**: Child `coder` conversations assigned an isolated worktree are fenced to their worktree path; the primary agent inspects, lands, or discards those changes serially using the root-only `worktree_land(action="diff"|"apply"|"discard", conversation_id=...)` tool.

---

## Session Inspection, Export, and Replay

### Trajectory Debugger

Open the local causal timeline inspector for the most recent session in the current directory:

```bash
grow trajectory
grow trajectory <session-id> --no-open
```

`grow trajectory` serves a loopback-only viewer with a random URL token over `journal.jsonl`, allowing you to inspect turns, model requests, tool calls, compaction boundaries, and child subagent conversations without mutating the session.

### Export a Transcript Tree

Export a session and its child subagent conversations as Markdown:

```bash
grow export <session-id>
grow export <session-id> ./reviewed-session
```

Without an output path, Grow creates `./<session-id>/` in the current directory with `transcript.md` and `subagents/<child-id>/transcript.md` files. Grow refuses to overwrite an existing destination directory.

### Replay a Session

Replay a saved session in a read-only terminal viewer:

```bash
grow replay <session-id>
grow replay <session-id> --speed 4
```

Replay renders recorded conversation and tool events without reconnecting models, running tools or hooks, or modifying session files. Use **F8** or **Space** to pause/resume, **+** / **-** to adjust speed, **]** to step forward, and **Ctrl+D** twice within one second to exit.

### Persistence Format and Disk Usage

- **`journal.jsonl`**: Append-only newline-delimited JSON (Solaris Schema v8) recording every turn, message, tool call, approval decision, compaction anchor, and child conversation event.
- **`index/manifest.json`**: Plain JSON summary of session metadata (session ID, working directory, title, timestamps, active model, sandbox profile, parent session lineage) cached for fast listing and repairable from `journal.jsonl`.
- **`artifacts/`**: Content-addressed blobs storing oversized tool outputs, submitted Plan Markdown snapshots, and compaction data. Use `grow du` to inspect disk usage across `$GROW_HOME`.

---

## Tips

- Use `/new` to start fresh when your current context is no longer relevant.
- Use `/compact` proactively in long sessions; `recall_context` lets the agent page through compacted details on demand.
- Use `/rewind` (`Esc` twice) to branch the conversation timeline back to an earlier prompt without modifying workspace files on disk.
- In headless mode, capture `sessionId` from `--output-format json` and pass it to `-r` for multi-step automations.
- Check `/info` (`/session-info`) to monitor context window consumption and token usage.
