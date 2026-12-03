## ADDED Requirements

### Requirement: Declarative per-session storage layout, session-scoped locks, and native fork/delete

`grow-runtime` SHALL configure `solaris-agent` `AgentServer` over `$GROW_HOME` with `StorageOptions` set to `StorageLayout::PerSessionDir` and `StorageLockScope::Session` (`sessions_dir = "sessions"`, neutral `lock_file = ".lock"`, `journal_file = "journal.jsonl"`), storing each CLI session directly at `$GROW_HOME/sessions/<grow_session_id>/` using `<grow_session_id>` as the Solaris session identifier alongside host-owned `grow-session.json` and `file-baselines/` in `crates/grow-runtime/src/storage.rs`. Exclusive per-session write ownership SHALL be enforced solely by Solaris session locks without spawning a leader daemon or opening `.lock` directly from host code. Forking and deleting sessions SHALL delegate to Solaris `AgentServer::fork_session` and `AgentServer::delete_session`.

#### Scenario: Concurrent multi-terminal sessions do not contend on locks

- **WHEN** two separate `grow` processes open two distinct `grow_session_id` sessions under the same `$GROW_HOME`
- **THEN** each process acquires only its own `$GROW_HOME/sessions/<sid>/.lock` via Solaris `StorageLockScope::Session` and executes model turns and tool calls concurrently without lock contention.

#### Scenario: Active session lock is detected on duplicate attach

- **WHEN** a second `grow` process attempts to open a `grow_session_id` currently held by another live process
- **THEN** `grow-runtime` translates Solaris `409 session-already-open` into `StorageError::VolumeLocked`, surfaces live-session status in read-only listings via active-session metadata without opening `.lock`, and refuses duplicate write attachment.

#### Scenario: Forking a session at head or historical safe-point preserves artifact references

- **WHEN** the user invokes `/fork` or `--fork-session` from a stationary session head or from a historical `point_id` (including across processes while a source session runs later turns)
- **THEN** `grow-runtime` delegates to `AgentServer::fork_session`, linearizing commits `1..K` into `$GROW_HOME/sessions/<new_id>/journal.jsonl`, rewriting `session:meta.sessionId`, hardlinking referenced `artifacts/<sha256>` blobs, and returning the locked ready session handle.

### Requirement: Process-scoped MCP pool, native TaskBoard, and unified asynchronous task scheduling

`grow-runtime` SHALL maintain a process-scoped MCP client pool in `crates/codegen/mcp/src/pool.rs` so switching sessions within a TUI process does not terminate active MCP servers, and SHALL register active MCP tools alongside local coding tools (`read_file`, `write_file`, `search_replace`, `grep`, `list_dir`, `bash`, `monitor`, `scheduler_*`, `lsp`, `web_fetch`, `memory_*`) as `solaris_agent::ToolDefinition` entries in `crates/grow-runtime/src/tools.rs`, while enabling Solaris native Lane-1 `TaskBoard` (`TaskBoardConfig::enabled()`) in place of legacy serial `todo_write`. Mutating file tools SHALL be configured in `serialTools` and record pre-write snapshots for safe-point file rewind; one-shot `bash` commands SHALL execute natively on Solaris `ConcurrentPool` with OS `sandbox` profiles and `ToolContext.report_progress` streaming; cross-turn resident services and `Monitor` watchers SHALL return handles immediately without blocking `CompletionGate` and SHALL deliver discrete events and `/loop` schedule ticks via Solaris `ConversationHandle::post_event` (`synthetic: true` inbox delivery, never fabricating `role: "user"`).

#### Scenario: Session switch preserves process-level MCP connections

- **WHEN** the user switches from session A to session B inside the same `grow` TUI process while an MCP server is connected
- **THEN** `grow-runtime` closes session A without tearing down the shared MCP client pool and binds the active MCP tool definitions onto session B's `AgentServer`.

#### Scenario: Dynamic tool authorization combines rules, local hooks, Auto probe, and HITL approval

- **WHEN** a model invokes a local coding or MCP tool from root or a delegated subagent
- **THEN** `grow-runtime`'s `ApprovalPolicy::Dynamic` resolves the conversation's effective working directory from `eval_ctx.conversation_metadata`, evaluates static `deny/allow/ask` rules and local `PreToolUse` hooks first, uses `ConversationHandle::probe` for bounded `Auto`-mode safety classification when required, and emits `ApprovalDecision::RequireApproval` to Solaris `InteractionChannel` whenever explicit user confirmation is required.

#### Scenario: Native TaskBoard streams updates and active headlines without invalidating KV Cache

- **WHEN** the root or a `coder` subagent updates its `task_board`
- **THEN** Solaris executes the call on Lane 1 `ImmediateControl`, persists `conv:<cid>:board`, and emits `WatchStream` `task_board` events that `grow-runtime` projects to `TodoPane` and `SubagentEntry.active_headline`.

#### Scenario: Monitor and recurring Loop tasks deliver non-user events via post_event

- **WHEN** a started `Monitor` watcher emits a rate-limited event line or a `/loop` schedule interval fires
- **THEN** `grow-runtime` posts a `synthetic: true` attributed event via `ConversationHandle::post_event` (coalescing unconsumed schedule ticks by `coalesceKey`), waking an `Idle` conversation at `BoundaryCommit` without impersonating `role: "user"` or cancelling an active `ask_user` wait.

### Requirement: CompletionGate Stop/Goal unification, Coding Agents prompt loading/selection, subagent isolation, Behavior, Workflow, and Sideband orchestration

`grow-runtime` SHALL preserve Grow's local Coding Agent loading and selection pipeline (`crates/codegen/agent` built-in agents + project `<cwd>/.grow/agents/**/*.md` walking up to git root + user `~/.grow/agents/**/*.md` + CLI `--agent <name|path>` / `--agents <json>` + `[agent].name` / `[agent].definition` / `GROW_AGENT` defaults), rendering each selected `AgentDefinition` into the system prompt via Grow's layered `PromptContext` + `TemplateRenderer` (`PromptComposition::Extend` vs `Full`, preloaded `skills`, `AGENTS.md` + `.grow/rules/*.md` gated by `agentsMd`, and `tools`/`disallowedTools`/`effort` narrowing) while projecting `AgentDefinition × BehaviorId` (`Normal`, `Clarify`, `Plan`, `Workflow`, `Goal`), tool-subset narrowing, `allowAskUser`, and `settlePolicy` presets inside atomic Solaris `Directive` transactions and keeping `Profile` `implementationHash` invariant. Primary agent selection (`/agent` and `--agent`) SHALL enforce primary eligibility (`subagentOnly` definitions remain delegatable subagents only) and persist `agent_name` across `/resume` and `/fork`. Local `Stop`/`SubagentStop` hooks and intra-turn `Goal` verification SHALL run inside `CompletionGate.on_before_settle` / `settle_presets` (supporting zero-mutation `ctx.probe()` verification, `SettleDecision::Continue` without false `Idle`, and `SettleDecision::Pause`), while cross-milestone `Goal` continuation (`crates/grow-runtime/src/goal.rs`) advances across safe-points when idle. Concurrent subagents spawned via `conversation_spawn` (built-in `explore`/`general-purpose`/`coder`/`browser-use` and discovered custom `.grow/agents/*.md` profiles) SHALL receive dynamic host-isolated metadata via `AgentServerOptions.resolve_spawn_metadata`. Rhai `Workflow` child delegation (`crates/grow-runtime/src/workflow_host.rs`) and auxiliary `/btw`, `/recap`, `/flush`, and `/dream` runs (`crates/grow-runtime/src/sideband.rs`) SHALL execute over `solaris-agent` public `ConversationRegistry` and `sideband`/`probe` APIs without mutating main conversation history directly.

#### Scenario: Coding Agents discovery, PromptComposition, AGENTS.md, and live /agent switching govern the system prompt

- **WHEN** a workspace defines custom agents in `.grow/agents/*.md` (including `promptComposition: extend | full`, `agentsMd: true | false`, and `disallowedTools`) alongside `AGENTS.md`, and the user launches with `--agent` or runs `/agent <name>` mid-session
- **THEN** `grow-runtime` composes the active system prompt via Grow's `PromptContext` and `TemplateRenderer` (including or omitting standard guidance and `AGENTS.md`/`.grow/rules/` per the active `AgentDefinition`), enforces declared tool restrictions via Solaris `Directive`, rejects `subagentOnly` definitions as primary agents, emits `RuntimeEvent::AgentChanged`, and persists `agent_name` across `/resume`.

#### Scenario: Switching Plan and Normal behaviors enforces tool-surface boundaries

- **WHEN** the user switches Behavior to `Plan` (non-executing) and later approves the submitted plan
- **THEN** `grow-runtime` applies a `Directive` restricting active tools to read-only inspection plus plan submission during planning, routes plan review through `InteractionChannel`, and restores the full authorized coding toolset upon approval.

#### Scenario: Stop hooks and Goal settle gate intercept premature completion without false Idle

- **WHEN** a `Stop` hook blocks turn completion or an `Active` Goal triggers the `"goal"` settle preset with remaining work and empty host draft queue
- **THEN** `on_before_settle` returns `SettleDecision::Continue` (or `SettleDecision::Pause` when token budget or turn caps are exhausted), keeping the conversation active without emitting a premature `turn_completed` or fabricating `role: "user"` messages.

#### Scenario: Concurrent coder subagents receive dynamic worktree metadata via resolve_spawn_metadata

- **WHEN** the root agent spawns a `coder` subagent in a Git repository via `conversation_spawn`
- **THEN** `grow-runtime`'s `resolve_spawn_metadata` hook binds child metadata without allowing model-supplied metadata overrides, and read-only `conversation_metadata` propagates to `ToolContext`, `ApprovalEvaluationContext`, and `TurnSettleContext`.

#### Scenario: Auxiliary side-questions and memory flushes do not pollute main context

- **WHEN** the user runs `/btw`, `/recap`, `/flush`, or `/dream`
- **THEN** `grow-runtime` executes the request via Solaris read-only `sideband` or `probe` sharing the conversation's static prefix without appending synthetic user prompts into the primary conversation messages.
