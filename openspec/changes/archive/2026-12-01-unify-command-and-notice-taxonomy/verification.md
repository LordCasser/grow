# Verification — `unify-command-and-notice-taxonomy`

## 1. Automated Test Suites

| Command | Result |
|---|---|
| `cargo test --offline -p pager-render --lib` | **1,029 passed**, 0 failed, 1 ignored |
| `cargo test --offline -p pager --lib` | **6,698 passed**, 0 failed, 7 ignored |
| `cargo test --offline -p pager --test settings_e2e` | **235 passed**, 0 failed |
| `cargo test --offline -p pager-minimal -- --test-threads=1` | **105 passed**, 0 failed |
| `cargo test --offline -p cli` | **3 passed**, 0 failed, 2 ignored |
| `cargo build --offline --bin grow` | Succeeded (`target/debug/grow`) |
| `openspec validate --all --strict --no-interactive` | **23 passed**, 0 failed |

### Added / Updated Behavioral Unit Tests
- `crates/codegen/pager/src/views/slash_dropdown.rs`:
  - `command_column_stays_aligned_and_right_badge_degrades_gracefully`: verifies strict left-column alignment of `/command` across selected & unselected rows (zero shifting `❯` prefix), right-aligned lowercase taxonomy/provenance (`session` / `skill` / `plugin`), deduplication of `[skill]` tags, and graceful narrow-width degradation (`< 56` drops badge, `< 34` drops description).
  - `tagged_command_row_renders_bracketed_tag`: updated to verify restrained dim metadata foreground (`theme.gray_dim`) instead of saturated blue.
- `crates/codegen/pager/src/slash/acp_command.rs`:
  - Verified legacy wire `CommandKind` compatibility (`control`/`settings` → `Config`, `view` → `Inspect`, `run`/`extension` → `Action`).
- `crates/codegen/pager/src/scrollback/blocks/notice.rs`:
  - `notices_omit_all_caps_category_prefixes_and_use_restrained_info_color`: verifies zero ALL-CAPS prefixes (`CONTROL`, `LIFECYCLE`, `NOTICE`, `COMMAND`, `COORDINATION`, `SUBAGENT`) across all `NoticeCategory` variants and neutral `NoticeTone::Info` color (`theme.text_secondary`).
  - `error_and_warning_notices_emit_semantic_accent_rail_and_prefix_glyph`: verifies `accent_error` / `warning` left rails + bold `✗ ` / `! ` prefixes + neutral `· ` for routine `Info` milestones.
  - `toast_tone_inference_and_prefix_formatting_cover_semantic_cases`: verifies `NoticeTone::infer_from_message` and `NoticeTone::format_toast_text` across success, error, warning, and info messages (without double-prefixing existing icons).
- `crates/codegen/pager/src/transcript_projection/tests.rs`:
  - `turn_completed_maps_error_and_rate_limit_tones_without_leaking_prompt_id`: verifies `TurnCompleted` strips internal `prompt_id` and maps `"error"` → `NoticeTone::Error`, `"rate_limit"` → `NoticeTone::Warning`.

## 2. Live PTY Verification (`120×40`, isolated temp `HOME`)

Launched `./target/debug/grow` in a real `120×40` PTY with isolated temp config (`mock/mock-fast`), opened the `/` completion dropdown, and created a session + ran `/vim-mode`:

```text
         /quit            Quit the application                                                                session  █
         /help            Browse commands and keyboard shortcuts                                              inspect
         /shortcuts       Show keyboard shortcuts                                                             inspect
         /docs            Open How-to Guides or online Grow docs                                              inspect
         /home            Return to the welcome screen                                                        session
         /delete          Delete this session and return home                                                 session
```

Verified assertions:
- Every visible dropdown row aligns `/command` at the exact same column (`col 7`, 6/6 rows), with zero `❯` selection shift.
- Right column displays muted lowercase `session` / `inspect` taxonomy labels with zero `SESSION` / `VIEW` / `CONTROL` prefixes.
- `/docs` displays `Open How-to Guides or online Grow docs` (no `Build docs`).
- Active-session notice rendering contains zero `CONTROL  ` / `LIFECYCLE  ` / `NOTICE  ` prefixes.
