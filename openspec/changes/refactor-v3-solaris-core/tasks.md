# Tasks: Refactor Grow v3 onto Solaris Agent Core

Verification approach before checking off tasks:
- Spec check: `openspec validate --all --strict --no-interactive`
- Upstream SDK contract readiness: `solaris-agent` `v0.5.0` `cargo test` passes in `/Users/lordcasser/workspace/projects/solaris-agent/rust`
- Incremental crate compilation & unit tests: `cargo check --locked` and targeted `cargo test --locked -p <crate>` for each decoupled crate, `grow-runtime`, `pager`, and `cli`
- End-to-end verification: headless (`grow -p`) and TUI/PTY smoke tests covering multi-protocol configuration, tool execution + approval, Behavior/Goal/Workflow, Memory/Sideband, Fork/Rewind, and multi-terminal volume lock isolation

## 1. OpenSpec Baseline & Upstream Solaris v0.5.0 Alignment

- [x] 1.1 Establish `refactor/v3.0` branch cleanly after preserving `v2.6.20` working-tree WIP, and author `proposal.md`, `design.md`, delta `specs/`, and `tasks.md` passing `openspec validate refactor-v3-solaris-core --strict --no-interactive`.
- [x] 1.2 Confirm `solaris-agent` `v0.5.0` Rust crate delivery (`openai-responses` / `anthropic-messages` with model-bound reasoning signature provenance, multimodal `image` blocks, unified `WatchStream` + `tool_progress` + `503 slow-observer`, `context_budget`, `allowAskUser`, `Conversation.metadata`, `post_event` non-user `Inbox` ingress, bounded `compact` options) and wire workspace dependency in root `Cargo.toml`.

## 2. Decouple Retained Leaf UI & Local Capability Crates

- [x] 2.1 Remove `agent-client-protocol`, `tools`, and `diagnostics` coupling from `pager-render` and `client-support`, keeping pure terminal rendering, clipboard, and image helpers compiling cleanly (`cargo check -p pager-render -p client-support`).
- [x] 2.2 Slim `ptyctl` (library-only PTY controller without standalone HTTP/WS CLI daemon), `sandbox` (remove legacy shell-hook acoplings), `hooks` (local/project command & HTTP hooks without plugin sources), `memory`, and `tools` (retain standard/`concise`/`hashline` file tools, PDF/image reader, `bash`, `lsp`, `skills` discovery, `web_fetch`; drop legacy `subagent`/`goal`/`acp` glue).

## 3. Implement `crates/grow-runtime` Host Layer over Solaris Agent

- [x] 3.1 Scaffold `crates/grow-runtime` with single-session Solaris sub-volume management (`$GROW_HOME/sessions/<id>/` + inner `"main"` session + `grow-session.json` summary index), lock detection, CoW `/fork`, and `hunk-tracker` safe-point file rewind synchronization.
- [x] 3.2 Implement process-scoped MCP client pool (`stdio` + `Streamable HTTP`) and bridge local coding tools + `sandbox` + local `Hooks` + `probe()`-backed `Auto` safety classifier into `solaris_agent::ToolDefinition` and `ApprovalPolicy::Dynamic`.
- [x] 3.3 Implement `AgentDefinition × BehaviorId` (`Normal`, `Clarify`, `Plan`, `Workflow`, `Goal`) `Directive` controller, host-owned `QueuePane` draft queue, `Goal` idle continuation controller, Rhai `workflow` host service over `ConversationRegistry`, `sideband()`-backed `/btw` + `/recap` + `/flush` + `/dream`, and `/trajectory` web viewer over Solaris `Journal`, verified with `cargo test -p grow-runtime`.

## 4. Cut ACP / Leader / Marketplace from Pager & CLI and Prune Legacy Crates

- [x] 4.1 Migrate `pager` and `pager-minimal` off `acp-transport`, `shell`, `leader_cluster`, and `/plugins` + `/marketplace` modals onto `grow-runtime` typed commands, snapshots, `WatchStream` (including `slow-observer` reconnect), and `InteractionSubscription`.
- [x] 4.2 Rewrite `crates/codegen/cli` as a clean composition root over `grow-runtime`, `pager`, and `grow -p` headless runner without `leader` or `agent` ACP server subcommands.
- [x] 4.3 Delete obsolete workspace crates (`shell`, `shell-base`, `chat-state`, `acp-transport`, `plugin-marketplace`, `sampler`, `sampling-types`, `compaction`, `prompt-queue`, `token-estimation`, `extension-types`, `announcements`, `grow-http`, `codebase-graph`, `ptyctl-cli`, etc.) and clean workspace `Cargo.toml`.

## 5. Documentation Synchronization & Final Verification

- [x] 5.1 Clean historical patch notes out of `docs/development.md`, add three-tier module `README.md` guides for `grow-runtime` and restructured crates, and update user documentation to reflect v3 architecture.
- [x] 5.2 Run `cargo test` across workspace crates, headless & TUI integration verification, and `openspec validate --all --strict --no-interactive`.

## 6. Absorb Solaris `v0.6.0` + `v0.7.0` Native Primitives & Preserve Coding Agents Prompt Selection

- [x] 6.1 Update OpenSpec delta specs and design to `solaris-agent@0.7.0` (`PerSessionDir`, `StorageLockScope::Session`, `.lock`, `fork_session`/`delete_session`, `CompletionGate`, `TaskBoard`, `resolve_spawn_metadata`, and Coding Agents system-prompt loading/selection).
- [x] 6.2 Migrate `grow-runtime` storage, locks, `/fork`, `/delete`, and `/trajectory` onto `0.7.0` `PerSessionDir` + `StorageLockScope::Session` (`journal.jsonl`, `artifacts/`, `.lock`), removing `"main"` inner session nesting and manual CoW fork/lock shims.
- [x] 6.3 Wire `0.6.0` `CompletionGate` (`on_before_settle` + `settle_presets` `"hooks"`/`"goal"` + `Directive("settlePolicy")`), native Lane-1 `TaskBoard` (replacing legacy `todo_write`), `AgentServerOptions.resolve_spawn_metadata` + 4-callback `conversation_metadata`, and full Grow Coding Agents discovery/prompt composition (`PromptComposition::Extend|Full`, `AGENTS.md`/`.grow/rules/`, preloaded `skills`, `tools`/`disallowedTools`, `--agent`/`--agents`, live `/agent` switch) into `grow-runtime` and `pager` (`runtime_handler`, `effects`, `headless`, `subagent`, `transcript_projection`, `export_cmd`).
- [x] 6.4 Synchronize documentation and re-verify full workspace unit tests, expanded Solaris `0.6.0 + 0.7.0` + Coding Agents E2E tests (including cross-process historical `fork_session`, `Stop` hook / `Goal` settle gate, native `TaskBoard`, `resolve_spawn_metadata`, and live `switch_agent`), real `grow` CLI smoke tests, and `openspec validate --all --strict --no-interactive`.

## 7. Complete Wiring & End-to-End Verification of All Retained Non-Deprecated Capabilities

- [x] 7.1 Wire OS `sandbox` startup enforcement (`apply_sandbox_for_startup` + pre-sandbox resume pinning + `sandbox_profile` persistence + `should_auto_allow_bash`), `FileToolsetMode` (`Standard`/`Concise`/`Hashline` + `[toolset.hashline]`), `WebFetchConfig`, `LspManager`/`LspBackendAdapter` (with folder-trust gating), and Solaris native `ProfileOptions.knowledge` (`_skills/` materialization for `load_skill`/`search_skills` + `[skills.toggle]` persistence).
- [x] 7.2 Wire live `ToolBridge` runtime drivers and gates: `GoalRuntimeHandle` (`create_goal`/`get_goal`/`update_goal` -> `GoalState` + Solaris `CompletionGate` `"goal"` preset via immediate `steer`), `Plan` approval gate (`plan_control(submit|amend)` -> `InteractionPrompt::PlanApproval` -> immediate `steer` write unlock + real retained plan queries), `/loop` `SchedulerActor` (`FinalizedToolset` lifetime + durable `acknowledged_channel()` + `SubagentEventSender` bridge + `delete_scheduled_task`), and Rhai `WorkflowHandle` driver (`search`/`inspect`/`draft`/`validate`/`run`/`publish`/`discard`/`control_run` over `serve_workflow_host_requests` + JSON Schema `const`→`enum` normalization for Solaris `oneOf` validation).
- [x] 7.3 Wire remaining TUI `Effect`s (local `! <cmd>` shell execution via `execute_local_bash_turn`, `ToggleSkill`, `ToggleMcpTool`, `McpSetupSubmit`, `RewriteMemoryNote`, `FetchShellSuggestions`, `FetchPromptSuggestion`) and remaining headless CLI flags (`--tools`, `--disallowed-tools`, `--rules`, `--max-turns`, `--restore-code`, `--wait-for-background`/`--background-wait-timeout`).
- [x] 7.4 Add 5 end-to-end Solaris tests (`e2e_goal_tools_drive_completion_gate_and_settle`, `e2e_plan_control_approval_gate_unlocks_writes`, `e2e_scheduler_loop_create_list_delete_and_local_shell_cmd`, `e2e_rhai_workflow_tool_search_draft_and_run`, `e2e_skills_knowledge_file_toolset_hashline_webfetch_and_headless_clamps`), verify real `grow` CLI binary smoke tests, and pass `openspec validate --all --strict --no-interactive`.
- [x] 7.5 Fix real-world `~/.grow/config.toml` Solaris provider ingestion (`sanitize_solaris_endpoint_headers`, table-form `reasoning_efforts`, `output_limit`, mixed-backend router provider splitting, loopback keyless proxy fallback), fix Welcome `Ctrl+Q`/`Ctrl+N` immediate actions & visible `PendingHint` rendering, clear `mcp_init_progress` on session readiness + non-blocking MCP startup/shutdown, and ship refreshed Grow 3.0.0 Solaris Braille character art & Welcome hero UI.
