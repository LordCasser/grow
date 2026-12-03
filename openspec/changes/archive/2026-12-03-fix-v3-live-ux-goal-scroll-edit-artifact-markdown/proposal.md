# Fix Grow v3 Live UX: Goal/Orchestrator, Goal Stats, History Paging, Edit Setting, ReadArtifact, Markdown, and Child Titles

## Why

Live Grow v3.0 testing uncovered six concrete runtime and TUI defects:
1. Markdown auto-compacts unquoted `/...` fragments after inline code (e.g. `` `arraylength`/数组读取… ``) into erroneous cyan underlined `file://` links while stripping `/`.
2. Running `/goal set` or `/goal resume` while in `Orchestrator` forcibly switches to `Goal` (dropping read-only coordinator rules), while Goal token/cache/updated statistics stay stuck at zero across multi-step turns.
3. Heavily verb-folded sessions and fullscreen child views fail to page older history cleanly when reaching viewport boundaries.
4. Pending `Edit` tool calls without `raw_input` trap edits in `Expanded` mode, and users lack a live Settings toggle for default edit expansion.
5. `read_artifact` loses Solaris payload fields (`artifactRef`/`nextOffset`/`totalBytes`/`text`) and breaks verb groups with bare cyan rows.
6. Child conversations lack concise titles because `conversation_spawn` omits a title parameter and falls back to raw prompt slices.

## What Changes

- Tighten Markdown prose reference scanning (`crates/codegen/markdown/src/parse.rs`) to reject inline-code-adjacent tokens, CJK sentence punctuation, and single-segment `/...` tokens.
- Preserve `BehaviorId::Orchestrator` (coordinator instructions and restricted tools plus `get_goal`/`update_goal`) when activating/resuming a Goal; add durable/live Goal usage breakdown (`GoalUsageTotals`, `created_at`, `updated_at`) updated per step and projected into `GoalDisplayState` + live `ContextUpdated`/`UsageUpdated`.
- Fix child-conversation history paging (`conversation_id`), scrollbar boundary triggers when content fits viewport, and automatic viewport-fill chaining on partial `Latest` pages; hydrate `parts`-based message text safely.
- Fix `Edit` `summary_untrusted` sticky expansion and add live `edit_expanded_by_default` (`SettingOwner::Pager`, persisted to `[pager.scrollback.blocks.edit].expanded_by_default`).
- Preserve Solaris `read_artifact` structured payload & `text` with lightweight `artifact_ref -> source_label` attribution, map `"not-executed"`/`"backgrounded"` tool statuses, and fold `read_artifact` cleanly as a Read-family verb-group member with byte-range display.
- Support explicit `Title:` first-line convention in delegation prompts plus non-blocking sideband title summarization (`sideband.rs`) cached in session metadata for child conversations.

## Impact

- Affected specs: `behavior-goal`, `client-surfaces`
- Affected crates: `crates/codegen/markdown`, `crates/grow-runtime`, `crates/codegen/pager-render`, `crates/codegen/pager`
