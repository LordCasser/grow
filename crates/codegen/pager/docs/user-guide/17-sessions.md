# Session Management

Grow saves every conversation to disk automatically. Whether you work in the TUI, in headless mode, or over agent stdio, Grow records the exchange as a session. You can resume, rewind, or compact it. This document describes how to manage sessions.

---

## What Sessions Are

A session is a persistent conversation with full history. It includes:

- All user prompts and agent responses
- Tool calls and their results
- TODO/task list state
- File snapshots for rewind
- Token usage and turn counts
- Subagent sessions (when enabled)

Sessions are identified by a unique session ID (a UUIDv7 when Grow generates it; a client may supply its own ID with `-s`) and stored on disk under `~/.grow/sessions/`. Set `GROW_HOME` to override the base directory; when it is unset, Grow uses `~/.grow`.

---

## Storage Layout

Grow stores each session in its own directory, grouped by working directory. It URL-encodes the working directory to name the group. When the encoded name exceeds 255 bytes, it instead uses a slug plus a hash and records the original path in a `.cwd` file inside the group.

```
~/.grow/sessions/<encoded-cwd>/<session-id>/
  summary.json            # materialized index metadata and title projection
  timeline.jsonl          # authoritative causal ledger for runtime recovery
  sidebands/<id>/timeline.jsonl  # independent auxiliary-model ledgers
  updates.jsonl           # derived ACP replay/display stream
  prompts/                # immutable content-addressed oversized-prompt blobs
  resources_state.json    # tool-runtime Resources (separate transactional domain)
  rewind_points.jsonl     # file snapshots for /rewind undo
  artifacts/              # immutable content-addressed artifacts referenced by Timeline facts
```

`summary.json` is a rebuildable index entry. It records the model, timestamps, lineage, and the latest canonical title projection; it owns neither conversation content nor title identity. `timeline.jsonl` is the parent causal ledger used to recover model context and lifecycle state. Auxiliary model work lives only in its linked Sideband ledger. `updates.jsonl` is a client replay/display stream and never participates in model-context recovery. `prompts/` contains immutable blobs referenced from Timeline by `artifact:prompt:blake3:<hash>`; local paths are materialized only in the outgoing model request. A fork validates and copies only the blobs referenced by its selected Surface, while state export/import transfers the exact referenced blob set. `resources_state.json` belongs to tool-runtime resources such as scheduler state and citation counters; it is not a second conversation history and is never copied into a fork. The current local TODO plan, links, waits, and review obligations are owned by the session Timeline. The Todo resource and ACP plan updates are projections of that committed plan, including after resume.

A subagent has its own session directory with its own `summary.json`, `timeline.jsonl`, Sidebands, prompt blobs, and artifacts. The parent Timeline stores only spawn/end facts and an exact reference to the child result; the child Timeline stores its seed-source and terminal result. Session state export/import operates on one session entity at a time, so archiving a full delegation tree requires exporting each referenced child identity as well. A parent can be imported before a child, but resume and other dereferencing operations remain unavailable until the child is present and the causal link validates.

---

## Starting and Ending Sessions

### New Session

The TUI creates a new session each time you launch. To explicitly start fresh mid-session:

```
/new
```

This clears the current context and begins a new conversation.

### Exit

Request session-tree suspension and quit Grow:

```
/quit
```

In the TUI, the default keyboard gesture is `Ctrl+D` twice within one second. The first press only arms confirmation; the second requests suspension of every session tree owned by this process. `Ctrl+C` keeps its input-clearing and current-turn cancellation behavior and never exits. Grow keeps waiting for the session trees to finish saving. Press `f` to force quit if needed, at the risk of losing the ability to resume. If Grow reports a suspension failure, press `r` to retry.

To leave the current session but stay in Grow, use `/home` to return to the welcome screen.

### Suspension and recovery

A confirmed exit or update restart preserves the original session and child identities, admitted input, TODO/wait relationships, Turn limits, and Goal state. Resume validates the checkpoint, workspace, routes, and ownership before restoring the unfinished tree. It does not turn a stopped Goal back on or skip a user or permission wait.

When a paused Goal is ready to continue, use `/goal restart` after resume. Grow checks the restored Goal tool catalog before continuing.

Resume restores the confirmed Behavior and Plan phase independently of the transcript. Opening an older history page does not change the current Behavior, restart a completed turn, or add token consumption. An unfinished logical turn keeps its recorded usage across suspension; its eventual result includes the usage recorded before and after resume.

The main view first loads a recent history window. Scroll toward an unloaded edge to fetch the next segment in the same transcript. Enabling `/timeline` also loads a separate list of prompt positions; clicking a position outside the loaded window reads content around that target directly. A distant jump leaves a visible gap where intervening history has not been loaded. The [continuous history contract](../../../../../openspec/specs/client-surfaces/spec.md#requirement-main-transcript-scrolls-through-bounded-history-windows) records the window behavior; the [accounting contract](../../../../../openspec/specs/session-timeline/spec.md#requirement-suspended-logical-turns-restore-their-accounting-attribution) covers usage across resume.

Open Tasks with `Ctrl+G`, then press `h` to see interrupted commands in completed history. The elapsed time includes the time a command ran in the foreground before `Ctrl+B`. Older records may display elapsed time based on the available history timestamps.

New child Spawn facts record their birth MCP membership. A suspended child from
an older version that lacks this fact cannot be cold-resumed for execution;
its history remains readable. Grow does not infer the missing grant from the
current configuration or copy old in-memory permits.

Suspension is a durable execution boundary, not a copy of process memory. In-flight model transport and external commands may be interrupted. Their recorded output and outcome remain available; unknown side effects require inspection and commands are not automatically replayed. A forced exit or crash without a valid checkpoint cannot promise the same continuation.

The [session-tree contract](../../../../../openspec/specs/session-timeline/spec.md#requirement-suspended-trees-resume-the-original-identities-automatically) defines recovery, and the [exit contract](../../../../../openspec/specs/client-surfaces/spec.md#requirement-confirmed-quit-waits-for-session-tree-suspension) defines confirmation and failure handling.

### Delete the current session

```
/delete
```

Confirms, then permanently removes the session history and returns to the welcome screen. From `/resume` or the welcome session list, press `d` then `y`. On the [Agent Dashboard](23-dashboard.md), select the session, press `Ctrl+X`, then `D`, and confirm with `Y`. `N` / `Esc` cancels. Repeating `Ctrl+X` only stops work and never deletes history.

---

## Resuming Sessions

### From the TUI

Use the `/resume` command to browse and resume previous sessions:

```
/resume
```

This opens a session picker that lists recent sessions for the current workspace. Select a session to resume it. The command takes no arguments.

Typing in the picker filters the list by title and also searches your conversation content as you type; content matches appear under an "Extended search results" heading. Press `Ctrl+/` to search immediately without the brief pause.

To switch between, rename, or close the sessions that are currently active (the parent session and any forks), use `/agents`.

### From the Command Line

Resume a specific session by ID or title:

```bash
grow --resume <session-id-or-title>
```

A value that is not a session ID is matched against session titles for the current directory only, ignoring letter case (a simple lowercase comparison) — handy after `/rename`. If several sessions share the title, a single manually renamed session wins over auto-generated duplicates; otherwise the command errors and lists the matching IDs. UUID-shaped values are always treated as session IDs, never titles. Resuming by explicit session ID works from any directory and runs in the session's original working directory (`--cwd` does not relocate an existing session). Scripts should prefer IDs.

Run `grow --resume` without a value to resume the most recent session for the current directory (errors if none exists in that directory).

### From the Welcome Screen

When you launch `grow`, press `Ctrl+S` on the welcome screen to open the session picker for the current directory. Select a session to resume it.

---

## Forking and Renaming Sessions

### Fork

Branch the current session into a peer agent that starts from a copy of the conversation:

```
/fork [--worktree|--no-worktree] [directive]
```

Pass an optional `directive` to set the new session's first prompt. Use `--worktree` or `--no-worktree` to choose whether the fork runs in a new git worktree; omit both to be asked each time. The `--at <turn>` flag is not supported in this version.

### Rename

Rename the current session's title:

```
/rename <title>
```

---

## The /rewind Command

`/rewind` restores files to their state at an earlier point in the conversation. Use it to recover from mistakes.

```
/rewind
```

When you run `/rewind` (or press **Esc Esc** within 800ms while idle with an empty prompt and conversation messages), Grow:

1. Shows a list of rewind points (one per user prompt)
2. Lets you select which point to rewind to
3. Restores all files to their state at that point
4. Appends a branch-selection event so the chosen earlier Surface becomes active

File snapshots are recorded at each prompt, so you can go back to any previous state.

**Important:** `/rewind` modifies files on disk. The changes it reverts are lost unless you have them in git.

---

## The /compact Command

`/compact` compresses the conversation history to save context window space. Use it in long sessions where early messages are no longer relevant.

```
/compact
/compact [context]
```

The optional `context` argument lets you provide additional instructions about what to preserve during compaction.

Compaction does not delete the conversation. Grow freezes the current Timeline Surface and its stable `SurfaceId`s, preserves the recent user turn and verbatim tail, summarizes one older closed range in a linked `compaction-summary` Sideband, and shadows exactly that range with one summary node. The summary event records the complete stable-ID shadow set before the actor accepts the revision-guarded replacement. When a missing detail matters, the agent can call the read-only `context_recall` tool with a specific question. Grow then opens a separate `context-recall` Sideband over the calling agent's frozen, uncompressed branch history and returns a concise recollection as the tool result. Both the archived evidence and returned recollection have hard token budgets; Grow reserves headroom for the next assistant sample and fails closed when a safe result cannot fit. It does not page old messages back into the active Surface. The original messages remain immutable and can still be inspected in `grow trajectory`, found by session search, and expanded by cross-compaction rewind. There is no whole-history compaction mode or transcript/segment archive path alongside this mechanism.

### Auto-Compact

Grow automatically compacts the conversation when the context window approaches its limit. You will see a notification when auto-compact triggers. The `context_window` setting on your model configuration controls when this threshold is reached.

---

## The /session-info Command

View details about the current session:

```
/session-info
```

This shows:

- Session title (when set)
- Shell version
- Session ID
- Working directory
- Model (with a model hash for coding models)
- API backend and sandbox profile (when set)
- Context window usage (used and total tokens, with the percentage used)

In fullscreen and inline modes `/session-info` opens the tabbed usage modal (`Esc` closes it; content never enters the transcript). Click a row — Session ID, working directory, model — to copy it. Minimal mode keeps the inline scrollback output.

---

## Headless Session Management

In headless mode, you manage sessions through command-line flags:

```bash
# New session each time (default)
grow -p "Hello"

# Resume an existing session by ID or title (errors if it does not exist)
grow -p "Continue where we left off" -r <session-id-or-title>

# Continue the most recent session in the current directory
grow -p "What were we doing?" -c
```

In headless mode, resume an existing session with `-r`/`--resume`, which errors if the session does not exist, or continue the most recent session in the current directory with `-c`/`--continue` (or bare `-r`). A non-ID value is matched strictly against session titles for the current directory (including `--cwd`), ignoring letter case (a sole manually renamed match wins among duplicates; remaining duplicates error with their IDs; UUID-shaped values always take the ID path) — scripts should pass the session ID from JSON output (see below) to `-r`. Resuming by explicit ID works cross-directory and always runs in that session's original working directory.

Use `-s`/`--session-id` only to **create** a new session with a **UUID** (errors if the value is not a UUID, or if that ID already has a session under the target session directory). It does **not** resume an existing session — that was the old hidden upsert behavior; use `-r`/`-c` instead. Combine `-s` with `-r`/`-c` only when also passing `--fork-session` (forks history into a new ID; optional `-s` names the child UUID). This matches Claude Code’s anti-overwrite model (client preflight under the write cwd; sequential use is reliable, concurrent same-ID is best-effort).

To read the session ID back, request JSON output:

```bash
grow -p "Hello" --output-format json | jq -r '.sessionId'
```

---

## Agent stdio Session Management

When building with ACP, sessions are managed via protocol methods:

```typescript
// Create new session
const { sessionId } = await connection.request("session/new", {
  cwd: "/path/to/project",
  mcpServers: [],
});

// Load existing session
await connection.request("session/load", {
  sessionId: "existing-session-id",
  cwd: "/path/to/project",
  mcpServers: [],
});
```

The agent persists all session updates automatically. Clients can reconnect and load previous sessions by ID.

---

## The grow sessions Subcommand

List or search sessions from the command line. `grow sessions` requires a subcommand:

```bash
# List recent sessions for the current directory
grow sessions list

# Limit the number of results (default 20)
grow sessions list --limit 50

# Search sessions by keyword (matches titles and prompts)
grow sessions search "rate limit"
```

`grow sessions list` shows sessions for the current working directory, grouped by worktree label. Each row lists the session ID, the creation and update dates, the source status, and the summary. `grow sessions search` combines a local SQLite index with remote results.

---

## Worktree Sessions

When working with subagents or session forks, Grow can create isolated git worktrees per session. Each worktree gets its own copy of the working directory, so file changes in one session do not affect another.

Worktree sessions are managed internally through the `grow/git/worktree/*` extension methods. Key operations:

- **Create**: Create a new worktree for an isolated session
- **Apply**: Merge worktree changes back into the main working directory
- **Remove**: Clean up a worktree when the session is done

Resume a session in a fresh worktree with `grow -w -r <session-id>`.

---

## Session Storage Details

### Trajectory Debugger

Open the causal ledger for the most recent session in the current directory:

```
grow trajectory
```

Pass a session ID to inspect another session, or use `--no-open` to print the local URL without launching a browser. The page incrementally tails the main and Sideband timelines, defaults to aligned Input / Model / Tools lanes, and can regroup the same filtered events by layer, actor, class, or producer. Subagents currently share their family lane, while each ledger row retains the child ID; tool producers use names such as `tool:read_file`. Scrolling away from the live tail pauses following and exposes a single **Jump to live** action; scrolling to the top pages backward automatically. Layer, actor, class, producer, visibility, diagnostic outcome, and text filters remain separate from the timeline view. Selecting a row opens its canonical event inspector with exact Parent, Pair, Turn, and Step navigation, and the current view, filters, relation scope, and selected event stay in the URL for refresh or sharing. Agent/Behavior prompt-context changes and reprojections receive their own visible timeline marks, while terminal outcomes and model request metrics use type-specific summaries. Each launch uses a random URL token, rejects non-loopback bind addresses and non-local Host headers, and never mutates the session.

### Export a transcript tree

Export a session and its required subagent sessions as Markdown:

```sh
grow export <session-id>
grow export <session-id> ./reviewed-session
```

Without an output path, Grow creates `./<session-id>/` in the current directory. An explicit path names the output directory. Each agent has its own `transcript.md`; child transcripts live under `subagents/<child-session-id>/`, recursively, and the parent transcript links to its direct children. Grow rejects an existing destination instead of merging or overwriting it. CLI export writes files and does not use the clipboard.

The trajectory debugger also has a **Download conversation** action. It downloads a `.tar.gz` containing the same session-named directory and transcript tree, independent of the page's current filters.

Each export captures fixed ledger frontiers. A session may keep appending while the captured transcript is read; later records and unfinished final lines are excluded. Missing required sources, corrupt committed records, or inconsistent cross-session links fail the export. The capture is not an atomic transaction across all agents; retry after the writer settles if a required causal link is not yet available.

Transcript files are synced before an export is completed. Unix also syncs the containing directories, including the destination parent after publication; other platforms skip directory-handle operations when the standard filesystem API does not support them. Errors from file writes, file syncs, and supported directory syncs still fail the export. A parent-sync error after publication can leave the complete tree at the target while reporting failure. See the [portable transcript sync contract](../../../../../openspec/specs/client-surfaces/spec.md#requirement-transcript-tree-export-syncs-files-portably).

The [client-surfaces contract](../../../../../openspec/specs/client-surfaces/spec.md#requirement-cli-export-writes-a-session-transcript-directory-tree) defines the verified delegation tree and publication rules.

### Replay a session

Replay a saved session in a read-only terminal page:

```sh
grow replay <session-id>
grow replay <session-id> --speed 4
```

Playback defaults to `1×`; `--speed` accepts a finite positive number within the playback clock's range. The bottom panel replaces the session input area with playback state, speed, progress, historical time, and controls. Press **F8** from any view, or **Space** in the transcript, to pause or continue. **+** / **-** changes speed, and **]** advances to the next saved record while preserving a paused state. Use **Tab** / **Shift-Tab** to select rows, **Enter** to inspect a row, **←** / **→** to fold, **/** to search already displayed text, and **End** to follow the latest output. Click a subagent card to enter its captured process. **Esc** / **q** closes the current search, selection, detail, or child page one layer at a time; **Ctrl+D** twice within one second exits the read-only replay without starting execution. **Ctrl+C** retains local cancel/control behavior and never exits. The finished replay stays open for reading.

Replay captures the selected session and its valid descendant tree before entering the TUI, then only renders recorded information. It does not reconnect an agent, send prompts, execute recorded tools or hooks, answer old permission requests, or modify session files. Assistant and thinking text streams at an approximate pace because the original per-token timing is not stored. You can also start directly from a child session ID. Background-task stdout that was not captured in the transcript is labeled unavailable rather than read from a current task store.

Recorded cancellation and failure reasons remain visible. A new prompt does not imply that an earlier pending tool succeeded: without its own terminal record, the tool stays unfinished at the captured snapshot. Due cancellation, user input, and tool boundaries complete the preceding text reveal immediately; pausing freezes both events and text. Pasted text is ignored. Replay uses a captured snapshot and does not follow subsequent session writes.

Recorded Behavior changes and Plan phases appear during playback. Goal setup, pause, restart, completion, and clear update the displayed goal; cancellation of a turn alone does not stop it. Only recorded continuations are played, and old confirmation requests never become interactive approvals. If the display cache omits the latest Behavior or Goal state, a labeled captured-state notice restores the verified endpoint. Missing intermediate timing and unsaved interaction screens cannot be reconstructed.

The [client-surfaces replay contract](../../../../../openspec/specs/client-surfaces/spec.md#requirement-cli-replay-runs-an-isolated-observational-tui) covers the read-only and timing boundaries.

Historical timestamps use the local timezone offset at each recorded instant; if that offset cannot be resolved, they use UTC. A reliably bounded IDLE gap strictly longer than 30 seconds is shown as “跳过 xx IDLE 时间” and takes one second of playback time before speed scaling. A cold-recovery gap is labeled as an estimate. Active agents, tools, hooks, sidebands, and background tasks protect their recorded execution spans from ordinary IDLE compression. When a permission wait or timestamp boundary cannot be proven, replay remains conservative; use **]** to move ahead explicitly. Older sessions can lack the facts needed to recover exact timing or historical auxiliary output.

### Persistence Format

Grow stores runtime causality as newline-delimited JSON (JSONL). Each line in `timeline.jsonl` is a sequenced, self-contained lifecycle fact. This format supports:

- Incremental writes (append-only during a session)
- Deterministic recovery by folding one ordered ledger
- Easy debugging through `grow trajectory` (each line is valid JSON)

`summary.json` is plain JSON rather than JSONL. `timeline.jsonl` is the source of truth for session content, agent execution, Behavior/Goal control, and recoverable analytics snapshots; `updates.jsonl` remains the client replay stream. `grow sessions search` additionally maintains a local SQLite FTS5 index over session titles and prompts for fast keyword search.

### Session Metadata

`summary.json` records, among other fields:

- `info` -- the session ID and working directory
- `title`, `title_source`, and `title_event_seq` -- a rebuildable cache of the latest canonical `session/title` Timeline event
- `created_at` and `updated_at` -- creation and last-update timestamps
- `num_messages` -- client replay-update count
- `current_model_id` -- the model in use
- `parent_session_id` -- the source session for a fork or restore
- `agent_name` -- the agent definition active when the session was last saved

`summary.json` does not own the title. Generated titles, fallbacks, and `/rename` all append `session/title` events; title generation runs as a separately inspectable Sideband. The summary fields above are only a list/search cache and are repaired from Timeline on load.

### Disk Usage

Rewind point snapshots (copies of modified files) are the largest contributor to disk usage in sessions that modify many files. `/compact` reduces active model context, but intentionally does not discard the causal history required for recovery and cross-compaction rewind.

---

## Tips

- Use `/new` to start fresh when your current context is no longer relevant.
- Use `/compact` proactively in long sessions to keep the context window effective.
- Use `/rewind` to undo mistakes; it restores actual file snapshots instead of relying on the agent to reconstruct earlier state.
- In headless mode, capture the `sessionId` from JSON output and pass it to `-r` to build multi-step automations that maintain context.
- Check `/session-info` to see how much of your context window has been used.
