# Proposal: Harden Session Resume, DraftQueue Atomicity, Session Deletion, and Goal Lifecycle

## Why

Live v3 audit and historical 1.0–2.6.20 regression review identified four state-integrity bugs across session resumption, queued prompts, session deletion, and Goal execution:
1. `--resume` overwrites saved `meta.permission_mode` with global config default, and Pager's snapshot hydration drops `current_effort`.
2. `DraftQueue::reorder` mutates before validating IDs, failed steer/submit drops popped drafts, and prompts held during turn completion strand after edit release.
3. `Effect::DeleteSession` unconditionally closes the local runtime session before deleting and returns `runtime_invalidated: None`, stranding live sessions or failing to report exact invalidation.
4. Active Goals fail to pause on root `turn_failed`, do not persist settle/idle mutations to engine metadata, and evaluate `token_budget` against cumulative pre-Goal session tokens.

## What Changes

- Preserve persisted `meta.permission_mode` on session resume unless explicitly overridden, and propagate `current_effort` during Pager snapshot hydration.
- Make `DraftQueue::reorder` atomic, restore popped drafts on submit/steer failure, guard `submit_prompt_for` against active-to-idle TOCTOU, and drain idle drafts when edit holds end.
- Guard `Effect::DeleteSession` against closing busy sessions and accurately report `runtime_invalidated` (`Some(false)` vs `Some(true)`).
- Pause active Goals on root `turn_failed`, durably persist `GoalState` mutations to Solaris metadata, and track Goal `baseline_tokens` so `token_budget` measures Goal-window spend.
