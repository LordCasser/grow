# Proposal: Enable Solaris Auto-Compaction, Deduplicate Turn Errors, and Use Conversation Titles as Cross-Conversation Targets

## Why
1. Forensic analysis of long-running session `01a2376e-32b6-7f00-9956-56982155fa90` revealed that `grow-runtime::controller::build_solaris_profiles` never populated `ProfileOptions.context` (`ContextOptions.compaction` remained `None`), disabling Solaris automatic background (0.75) and blocking (0.95) compaction completely and allowing `main` to balloon to 675K real / 913K estimated input tokens on a 475K window before failing mid-stream.
2. When Solaris emits `turn_failed` with `code == message` (e.g., `code: "transport", message: "transport"`), `pager` blindly formats `format!("[{code}] {message}")`, rendering an unhelpful `[transport] transport` error line.
3. Cross-conversation actions (`Send to conversation`, `Ask conversation`, `Cancel conversation`, `Worktree …`, `Consulted by`, and `Waiting on …`) prefixed a long `namespace/role` label (e.g., 39-char `Software-engineering/software-architect`) before `clamp_activity_subject` (40 chars), silently truncating away the conversation's title so sibling conversations sharing the same agent role were indistinguishable. In addition, rows emitted before sideband title summarization finished or loaded from historical replay were never refreshed with the resolved title.

## What Changes
- Configure `ContextOptions { compaction: Some(CompactionOptions { model: compaction_model, ..Default::default() }), ..Default::default() }` on both root (`grow`) and subagent profiles in `grow-runtime::controller::build_solaris_profiles`, preserving `SidebandToolsMode::Inherit` for prompt-cache sharing and supporting live config reload.
- Format `RuntimeEvent::TurnFailed` cleanly in `grow-runtime` (forwarding concise structured `error.details` when present) and `pager` (`runtime_handler.rs`), eliminating `[code] code` duplication and providing clear descriptions for standard Solaris error codes.
- Unify cross-conversation target display around the conversation's semantic title (`format_conversation_target_label`) across `Send to conversation`, `Ask conversation`, `Consulted by`, `Cancel conversation`, `Worktree …`, `Waiting on …` (`conversation_observe`), and nested child delegation headers; store `target_conversation_id` on `OtherToolCallBlock` so late-arriving sideband titles (`SubagentUpdated`) and historical page loads (`apply_history_page_loaded` / `project_transcript_messages`) update existing cross-conversation rows in place.

## Impact
- **Modified crates**: `grow-runtime`, `pager`.
- **Delta specs**: `openspec/specs/context-compaction/spec.md`, `openspec/specs/client-surfaces/spec.md`.
