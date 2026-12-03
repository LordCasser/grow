# Proposal: Goal Detail Click-to-Copy

## Why
The top-bar Goal detail overlay (`crates/codegen/pager/src/views/goal_detail.rs`) captures all mouse events while open and exposes only a `[×]` close button, leaving users unable to select or copy the expanded Goal objective or completion report—especially in the `Complete` state where the archived objective and completion report fill the modal.

## What Changes
- Add top-border click-to-copy buttons to the Goal detail overlay (`[Copy goal]` / `[Copy]` in all states, plus `[Copy report]` when `Complete` with an archived completion report) with hover styling and pointer feedback.
- Add keyboard copy shortcuts inside the Goal detail overlay (`c` / `y` to copy the current Goal objective; `r` to copy the completion report when `Complete` and present).
- Render the active clipboard toast inside the Goal detail overlay bottom border/footer area (matching `line_viewer` and `block_viewer`) so copy confirmation is visible even when the overlay covers the scrollback area.

## Impact
- **Modified crates**: `pager` (`views/goal_detail.rs`, `app/agent_view/{mod.rs, session.rs, input.rs, render.rs}`).
- **OpenSpec delta**: `client-surfaces` adds the Goal detail copy requirement and scenarios.
- **Zero breaking changes**: Existing close (`Esc`/`g`/`q`/`[×]`), scroll (`Up`/`Down`/`j`/`k`/`PageUp`/`PageDown`/`Home`/wheel), and `goal_actions_hint` behavior remain unchanged.
