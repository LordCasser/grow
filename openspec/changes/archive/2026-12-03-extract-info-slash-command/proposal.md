# Proposal: Extract `/info` from `/usage info` as a Top-Level Slash Command

## Problem
Session metadata inspection (`Action::ShowSessionInfo`) is used frequently during interactive work (checking session ID, working directory, active model/effort, provider route, and copyable rows), yet it is currently nested under `/usage info`, requiring extra typing and conflating session metadata with token usage diagnostics.

## Goal
Promote session info into a dedicated top-level builtin slash command `/info`, keep `/usage` focused on token and context diagnostics (`/usage [context]`), and align the Command Palette, slash completion, user guide, and specification without retaining legacy `/usage info` compatibility shims.

## Scope
- `crates/codegen/pager/src/slash/commands/info.rs`: Add `InfoCommand` (`/info`) dispatching `Action::ShowSessionInfo`.
- `crates/codegen/pager/src/slash/commands/usage.rs`: Narrow `UsageCommand` to `/usage [context]` (remove `info` argument & suggestion).
- `crates/codegen/pager/src/slash/commands/mod.rs` & `command.rs`: Register `InfoCommand`, add `"info"` to `CommandKind::Inspect` and `SHELL_RESERVED`, update and add unit tests.
- `crates/codegen/pager/src/views/modal.rs` & `usage_modal.rs`: Route Command Palette's `Session Info` row to `/info` and refresh doc comments.
- `crates/codegen/pager/docs/user-guide/04-slash-commands.md`: Document `/info` and `/usage [context]`.
- `openspec/specs/client-surfaces/spec.md`: Update the converged Grow v3 slash command catalog requirement.
