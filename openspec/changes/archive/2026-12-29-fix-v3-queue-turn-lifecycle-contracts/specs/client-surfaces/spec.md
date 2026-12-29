## ADDED Requirements

### Requirement: Headless wait-for-background retains event streaming until background work and root summary turns settle
When `grow -p --wait-for-background` is enabled, the headless event loop SHALL NOT terminate stdout/JSON emission on the initial `"main"` `TurnCompleted` while detached non-monitor background tasks, active child conversations, or `"main"` wake/summary turns remain in progress (up to `background_wait_timeout`), and `RuntimeController::wait_for_background_work` SHALL also wait for `"main"` to settle out of `active` lifecycle before shutdown.

#### Scenario: Subagent or background task triggers a main summary turn under --wait-for-background
- **WHEN** `grow -p --wait-for-background` finishes Turn 1 while a child subagent or background command is still running, and that work finishes and wakes `"main"` for a final summary Turn 2
- **THEN** headless continues streaming Turn 2 deltas and tool events to the emitter, waits until Turn 2 settles (or `background_wait_timeout` expires), and emits the final completion result without truncating Turn 2 during shutdown
