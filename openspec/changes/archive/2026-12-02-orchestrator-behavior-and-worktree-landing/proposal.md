# Proposal: Orchestrator Behavior (Replacing Clarify), Worktree Landing, and Multi-Subagent Hardening

## Why
1. **Non-blocking Foreground Coordination**: Users want a dedicated foreground orchestration mode that locks the primary conversation to a built-in coordinator role, prevents direct foreground coding/shell mutations, and dispatches any registered agent as isolated child conversations.
2. **Behavior Hygiene (No Entity Bloat)**: Keeping total Behaviors at 5 by retiring `BehaviorId::Clarify` (zero backward compatibility) and replacing it with `BehaviorId::Orchestrator`.
3. **Multi-Subagent Foundation Bugs Found by Code Audit**:
   - Root `default_retention = Persistent` + `max_active_children = 8` permanently locks out spawning after 8 child conversations (`409 max-active-children`).
   - Isolated worktree subagents can write directly into the parent checkout via absolute paths (`scope_tool_args_to_cwd` skips absolute paths; no worktree boundary fence), and worktree creation errors silently fall back to `parent_cwd`.
   - No host tool exists to inspect or land subagent worktree changes back into `base_cwd` with Stage 4 `/rewind` safety.
   - `parse_ask_user_questions` mismatches Solaris's native `ask_user` schema (`{"question", "options", "multiSelect"}`), `question_view` drops concurrent questions with a fabricated answer, `permission_queue` lacks `[1/N]` depth display and `ensure_child_subagent` lookup, `BashOutputChunk` hardcodes `conversation_id = "main"`, and `DraftQueue` drops image attachments.

## What Changes
1. **Replace `BehaviorId::Clarify` with `BehaviorId::Orchestrator`**:
   - Remove `Clarify` across `tool-types`, `grow-runtime`, `pager`, `pager-minimal`, and docs; add `Orchestrator` (`orchestrator`).
   - While `Orchestrator` is active, lock foreground `/agent` switching (`locks_primary_agent()`), apply the built-in coordinator instruction preset listing all delegatable agents, narrow `activeBinding.tools` to read-only domain tools + `worktree_land` (never putting `RESERVED_TOOL_NAMES` in `Directive("tools")`), and restore the session's previous agent and unnarrowed tools (`tools: null`) when leaving `Orchestrator`.
2. **Host-Only `worktree_land` Tool**:
   - Register `worktree_land(action: "diff" | "apply" | "discard", conversation_id)` exclusively on `"main"`.
   - Before `apply`, capture a Stage 4 `ShadowGitCheckpoints` snapshot at the latest safe point, apply tracked + untracked changes cleanly into `base_cwd`, and remove the child worktree on success (preserving it on conflict).
3. **Multi-Subagent Isolation, Interaction, and Visibility Fixes**:
   - Remove forced `default_retention = Persistent` on root (use `Ephemeral` for read-only subagents, raise `max_active_children` to 16).
   - Enforce a hard worktree write fence in `tools.rs` (`403 worktree-escape-denied`) and fail closed on git worktree creation errors.
   - Fix Solaris `ask_user` schema parsing, queue concurrent `AskUser` prompts cleanly (`question_queue`), ensure child registration before permission provenance lookup, display `[1/N pending]` on `PermissionView`, attribute `BashOutputChunk` to its real `conversation_id`, and preserve image attachments in `DraftQueue`.
   - Add explicit `RuntimeController::steer_conversation_for` + lightweight subagent steer/cancel actions and read-only tree task aggregation in `TodoPane` (without calling `set_foreground`).
