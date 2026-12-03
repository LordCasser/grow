# Verification: Refactor Grow v3 onto Solaris Agent Core (`v0.7.0`)

## 1. Upstream Solaris SDK (`v0.7.0`) & Workspace Compilation
- `Cargo.lock` resolves `solaris-agent v0.7.0` (path `../solaris-agent/rust`, unmodified).
- `cargo check --offline --workspace --tests`: **passed** (0 errors) with all 18 obsolete crates physically removed and workspace version at `3.0.0`.

## 2. `grow-runtime` Unit & Solaris `v0.6.0 + v0.7.0` + Complete Capability E2E Verification
- `cargo test --offline -p grow-runtime`: **38 unit tests + 11 Solaris E2E tests passed, 0 failed**:
  - `e2e_tool_approval_diff_preview_btw_behavior_fork_rewind_and_lock`: real `search_replace` + `PermissionMode::Ask` + Unified Diff preview, `409 session-already-open -> StorageError::VolumeLocked`, `/btw` sideband `probe()`, `Normal ↔ Plan` `Directive` (including `allowAskUser` & `settlePolicy`), model switch, native `fork_session`, and synchronized timeline + file `/rewind`.
  - `e2e_draft_queue_idle_drain_and_trajectory_viewer`: `DraftQueue` idle pop + `/trajectory` HTTP server serving `$GROW_HOME/sessions/<sid>/journal.jsonl`.
  - `e2e_per_session_dir_concurrent_sessions_historical_fork_and_atomic_delete`: two independent `RuntimeController`s opening distinct sessions under one `$GROW_HOME` via `StorageLockScope::Session` (`journal.jsonl`, `.lock`, `grow-session.json`), cross-controller historical `fork_session_at_point(point_id)` while source session stays actively open, locked delete rejection (`StorageError::VolumeLocked`), and atomic `delete_session` after close.
  - `e2e_task_board_streaming_stop_hook_completion_gate_and_spawn_metadata`: Solaris native Lane-1 `task_board` streaming `TaskBoardUpdated` + `active_headline` + `TodosUpdated`, and real `$GROW_HOME/hooks/stop.json` command hook bouncing inside `CompletionGate.on_before_settle` (`SettleDecision::Continue`, zero premature `TurnCompleted`) before settling on `stopHookActive: true`.
  - `e2e_agents_loading_prompt_composition_and_live_switch_agent`: project `.grow/agents/*.md` discovery (`promptComposition: extend` vs `full`, `agentsMd: true` vs `false`, `TemplateRenderer`, `disallowedTools`), `--agent` initial selection, rejection of `subagentOnly` (`explore`) as primary, live `switch_agent` + `RuntimeEvent::AgentChanged`, wire-level verification of system prompt & tool list deltas sent to the model, and `agent_name` persistence across `/resume`.
  - `e2e_subagent_spawn_metadata_and_custom_subagent_profile`: custom `.grow/agents/audit-helper.md` (`subagentOnly: true`) synthesized as a Solaris subagent profile, spawned via `conversation_spawn`, receiving its authored system prompt and `resolve_spawn_metadata` child `cwd` in `SubagentEntry`.
  - `e2e_goal_tools_drive_completion_gate_and_settle`: `create_goal` + `get_goal` -> immediate `steer` `"goal"` settle preset -> premature stop bounced by Solaris `CompletionGate` -> `update_goal(complete, completion_report)` -> settles cleanly with persisted `GoalStatus::Completed`.
  - `e2e_plan_control_approval_gate_unlocks_writes`: `Plan` mode read-only narrowing -> `plan_control(submit)` emits `InteractionPrompt::PlanApproval` & records retained plan -> user approval immediately unlocks write tools in the same turn via `steer` -> file written and `retained_plan_state()` marked approved.
  - `e2e_scheduler_loop_create_list_delete_and_local_shell_cmd`: `scheduler_create` + `scheduler_list` + `delete_scheduled_task` (with durable `AcknowledgedToolNotification` ack) + local `! <cmd>` execution via `execute_local_bash_turn` running in `cwd` with zero LLM calls.
  - `e2e_rhai_workflow_tool_search_draft_and_run`: `workflow(search)` discovers bundled `deep-research`, `workflow(draft)` creates `session:mini-wf`, `workflow(run)` validates + executes Rhai script via `serve_workflow_host_requests`, spawns a real Solaris child conversation, emits `RuntimeEvent::WorkflowPhase` + `WorkflowLog`, and delivers completion output.
  - `e2e_skills_knowledge_file_toolset_hashline_webfetch_and_headless_clamps`: Solaris native `load_skill`/`search_skills` over materialized `.grow/skills/`, `FileToolsetMode::Hashline` (`hashline_read`/`hashline_edit`/`hashline_grep`), `web_fetch`, and session clamps (`--disallowed-tools`, `--rules`, `--max-turns`).

## 3. Frontend & Retained Domain Crates Verification
- `cargo test --offline -p pager --lib`: **6,668 passed** on parallel sweep + `wrapped_quote_continuations_exclude_reinjected_prefix` **passed** in isolation (**6,669/6,669 effective**, 7 ignored).
- `cargo test --offline -p pager --test settings_e2e`: **235 passed, 0 failed**.
- `cargo test --offline -p pager-minimal -- --test-threads=1`: **105 passed, 0 failed**.
- `cargo test --offline -p pager-render --lib`: **1,027 passed, 0 failed**.
- `cargo test --offline -p cli --bin grow` & `cargo test --offline -p cli --test mcp_doctor`: **all passed, 0 failed**.
- Retained domain crates (`agent`, `hooks`, `memory`, `mcp`, `sandbox`, `workflow`): **all passed, 0 failed** (including `workflow` 69/69).

## 4. Real `grow` Binary E2E Smoke Test & Spec Validation
- `cargo build --offline -p cli --bin grow` → `./target/debug/grow --version` → `grow 3.0.0`.
- Real CLI smoke test against a local loopback OpenAI SSE server with `<ws>/.grow/agents/smoke-agent.md` + `<ws>/AGENTS.md` + `<ws>/.grow/skills/demo-skill/SKILL.md`:
  - `grow models` lists configured model;
  - `grow --agent smoke-agent --disallowed-tools bash --rules "SMOKE_CLI_RULE_MARKER" --sandbox off --session-id smoke-full-v3 --permission-mode always-approve -p "Say hello"` executes end-to-end (`exit 0`), verifies `SMOKE_AGENT_BODY_MARKER`, `SMOKE_AGENTS_MD_MARKER`, and `SMOKE_CLI_RULE_MARKER` in the HTTP `system` prompt, verifies `load_skill` / `search_skills` / `web_fetch` present and `bash` / `run_terminal_command` + superseded legacy subagent shims excluded from HTTP `tools`, persists Solaris `0.7.0` `PerSessionDir` (`journal.jsonl`, `grow-session.json` with `agent_name: "smoke-agent"` and `sandbox_profile: "off"`, `_skills/demo-skill.md`), and `grow sessions list` lists `smoke-full-v3`.
- `openspec validate --all --strict --no-interactive`: **19 passed, 0 failed**.

### Post-v3.0 Startup, Hotkey & Welcome 3.0.0 Verification
- `cargo test --offline -p mcp`: **7 passed, 0 failed**.
- `cargo test --offline -p grow-runtime`: **38 unit + 12 E2E passed, 0 failed** (including `e2e_real_world_config_reserved_headers_table_efforts_and_mixed_backend_router`).
- `cargo test --offline -p pager --lib` + `empty_state_logo_tests`: **6,672 passed, 0 failed**.
- `cargo test --offline -p pager --test settings_e2e`: **235 passed, 0 failed**.
- `cargo test --offline -p pager-minimal`: **105 passed, 0 failed**.
- `cargo test --offline -p cli --bin grow`: **2 passed, 0 failed**.
- Live PTY E2E against rebuilt `./target/debug/grow` with real `~/.grow/config.toml` (isolated `GROW_HOME` symlink):
  - Welcome v3.0.0 renders in `~0.18s` with `v3.0.0`, `Solaris Core`, active model readout, 4-row menu, and zero legacy `/feedback` copy or `invalid-endpoint` errors.
  - Single-press `Ctrl+Q` on Welcome exits cleanly (`rc=0`, `0.12s`).
  - Session creation succeeds with zero lingering `Starting session…` spinner; in-session double-press `Ctrl+Q` shows `press again to quit` and exits cleanly (`rc=0`, `0.12s`).
