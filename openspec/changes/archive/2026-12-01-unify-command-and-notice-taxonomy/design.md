# Design — Unified Slash Command & Notice/Toast Visual Grammar

## 1. Slash Command Taxonomy & Dropdown Layout (#A)
- **`CommandKind` (`crates/codegen/pager/src/slash/command.rs`)**:
  - Replace the 6 overlapping kinds (`Session`, `Control`, `Run`, `View`, `Settings`, `Extension`) with 4 user-centric kinds:
    - `Session` (`"session"`): session lifecycle & history (`new`, `resume`, `fork`, `rename`, `delete`, `home`, `quit`, `cd`, `rewind`, `compact`)
    - `Config` (`"config"`): model, agent, permission, behavior, UI & runtime preferences (`model`, `effort`, `agent`, `permission`, `ask`, `always-approve`, `auto`, `behavior`, `normal`, `clarify`, `plan`, `theme`, `vim`, `vim-mode`, `multiline`, `compact-mode`, `timestamps`, `minimal`, `fullscreen`, `settings`, `hooks`, `skills`, `config-agents`, `edit-prompt`, `toggle-mouse-reporting`)
    - `Inspect` (`"inspect"`): views, navigation, diagnostics, export & help (`dashboard`, `trajectory`, `timeline`, `context`, `usage`, `tasks`, `queue`, `find`, `jump`, `copy`, `export`, `transcript`, `history`, `session-info`, `view-plan`, `expand`, `mcps`, `workflows`, `agents`, `doctor`, `debug`, `help`, `shortcuts`, `docs`, `tutorial`, `release-notes`, `feedback`)
    - `Action` (`"action"`): immediate in-session actions (`btw`, `recap`, `remember`, `loop`, `workflow`, `workflow-run`)
  - **`CommandSource`** provenance (`BuiltIn`, `Skill`, `Workflow`, `Extension`):
    - Lowercase display labels (`"built-in"`, `"skill"`, `"workflow"`, `"plugin"`).
    - ACP parser (`parse_command_kind`) maps legacy wire strings (`"control"` / `"settings"` → `Config`, `"view"` → `Inspect`, `"run"` → `Action`, `"extension"` → `Action`) so ACP metadata stays cleanly decoded.
  - **Single right-side badge resolution in `slash_dropdown.rs`**:
    - Non-builtin sources (`Skill` / `Workflow` / `Extension`) display their provenance (`skill` / `workflow` / `plugin`) directly instead of duplicating `kind` + `[tag]`.
    - Builtin commands display `kind.label()` (`session` / `config` / `inspect` / `action`).
    - Explicit custom `row.tag` (e.g. `"new"`) only appends when distinct from the badge label.
- **Dropdown row geometry (`crates/codegen/pager/src/views/slash_dropdown.rs`)**:
  - Left padding: fixed 1–2 spaces (NO `❯ ` selection prefix; selection uses `bg_visual` + bold primary command text, matching modals/pickers with zero horizontal text shift).
  - Column 1: `/command` strictly left-aligned across every row.
  - Column 2: description (word-wrapped cleanly aligned to description start column).
  - Right column (shown when `row_w >= 56`): right-aligned dim lowercase badge (`theme.gray_dim`, or `theme.gray` on selected row).
  - Degradation: `< 56` drops right badge first; `< 34` hides description and preserves full `/command`.

## 2. Unified Notice / Event / Coordination / Toast Visual Grammar (#B–#E)
- **`NoticeTone::color` (`crates/codegen/pager/src/scrollback/blocks/notice.rs`)**:
  - `NoticeTone::Info` → `theme.text_secondary` (neutral monochrome instead of saturated `accent_system` blue!).
  - `Progress` → `theme.accent_running`, `Success` → `theme.accent_success`, `Warning` → `theme.warning`, `Error` → `theme.accent_error`.
- **`NoticeBlock` rendering (`notice.rs`)**:
  - Remove ALL-CAPS `CONTROL` / `LIFECYCLE` / `NOTICE` / `COMMAND` / `COORDINATION` / `SUBAGENT` prefixes.
  - `accent()` returns:
    - `NoticeTone::Error` → `Some(AccentStyle::static_color(theme.accent_error))`
    - `NoticeTone::Warning` → `Some(AccentStyle::static_color(theme.warning))`
    - Otherwise `None` (keeping quiet milestones clean without noisy bars).
  - `has_bullet()` / foldable marker: when `is_foldable()` is true (details or communication body present), foldable collapsed notices reuse the unified dim `▸` affordance (no horizontal jump!).
  - Leading inline glyph by `(tone, category)`:
    - `Error`: bold `accent_error` `✗ ` (`glyphs::ballot_x()`) + primary body text
    - `Warning`: bold `warning` `! ` + primary body text
    - `Success`: `accent_success` `✓ ` (`glyphs::checkmark()`) + secondary/muted body text
    - `Coordination`: bold `text_primary` `"Agent "` (or subtle `"Parent → "` when message already names parent; simply title-case `"Agent · "` when body doesn't already identify sender, or no noisy uppercase prefix at all — keep body primary when communication preview/body exists!)
    - `Info` / `Progress` routine milestones (`Control`, `Lifecycle`, `Ui`, `Command`): subtle `theme.gray_dim` `"· "` + muted body text (omitting `"· "` if body already starts with `✓` / `✗` / `·` / `◆`).
- **`transcript_projection.rs` (`TurnCompleted` & `apply_behavior`)**:
  - `TurnCompleted`: remove raw `prompt_id` from user-visible text! Map `stop_reason`:
    - `"error"` → `NoticeTone::Error`, concise `"Turn failed: {result}"` (or `"Turn failed"`)
    - `"rate_limit"` → `NoticeTone::Warning`, concise `"Turn rate-limited: {result}"` (or `"Turn rate-limited"`)
    - `"cancelled"` / `"interrupted"` → `NoticeTone::Info`, `"Turn cancelled"`
    - normal `"end_turn"` / other → `NoticeTone::Info`, `"Turn completed"` (or concise reason).
  - `apply_behavior`: render concise `"Switched to {label} mode"` instead of terse `"Behavior · {label}"`.
- **Transient Toast rendering (`app/agent_view/render.rs` + `notices.rs` + call sites)**:
  - Render subtle inline prefix on `Success` (`✓ `), `Warning` (`! `), `Error` (`✗ `); `Info` renders clean neutral `text_secondary` with no prefix noise.
  - Audit `show_toast` call sites across `app/agent_view/` and `app/root/` so failure messages (`Could not...` / `Couldn't...` / `Failed...`) use `NoticeTone::Error`, warnings/blocks/pending-confirmation use `NoticeTone::Warning`, and confirmations (`Copied...` / `confirmed`) use `NoticeTone::Success`.
