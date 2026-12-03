# Proposal — Unify Slash Command Taxonomy & Notice/Toast Presentation

## Problem
After the initial active TUI UX upgrade, two systematic presentation rough edges remain:
1. **Slash command dropdown (`slash_dropdown.rs`, `slash/command.rs`)**:
   - Variable-width ALL-CAPS blue `CommandKind` labels (`SESSION`, `CONTROL`, `VIEW`, `SETTINGS`, `RUN`, `EXTENSION`) are prepended before `/command`, making the primary `/command` scan column ragged and visually drowned by saturated blue uppercase labels.
   - `CONTROL` is an internal control-plane term overlapping with `SETTINGS`, while `RUN` + `[workflow]` / `[skill]` double-tags external commands.
   - Legacy `"Build docs"` branding remains in `/docs`.
2. **Fragmented scrollback & transient message taxonomy (`NoticeBlock`, `SessionEventBlock`, `SubagentBlock`, `Toast`)**:
   - `NoticeBlock` prepends loud ALL-CAPS `CONTROL` / `LIFECYCLE` / `NOTICE` / `COMMAND` / `COORDINATION` / `SUBAGENT` prefixes without semantic left accent rails, and `transcript_projection` renders internal `prompt_id` strings (`Turn p_... · end_turn`) as blue `CONTROL` info blocks even on `error`/`rate_limit`.
   - `NoticeTone::Info` uses saturated `accent_system` blue, and 50+ `show_toast` call sites default to `Info`, causing failures (`Couldn't save pasted image`, `Could not render diagram`) and warnings to render in info-blue.

## Scope (5/5 Approved in Web Preview)
- **#A**: Converge `CommandKind` to 4 user-facing groups (`session`, `config`, `inspect`, `action`) + direct provenance display (`skill`, `workflow`, `plugin`); restore `/command` to strict left-aligned column 1; place muted lowercase category/source on the right with narrow-width degradation; remove jumping `❯` row prefix; update `"Build docs"` → `"Grow docs"`.
- **#B**: Remove ALL-CAPS `CONTROL` / `LIFECYCLE` / `NOTICE` prefixes on scrollback notices; render routine milestones/state transitions with quiet neutral `·` / `✓` glyphs and secondary gray; clean `TurnCompleted` projection to omit raw `prompt_id` and map `error`/`rate_limit` to semantic warning/error tones.
- **#C**: Unify `COMMAND` receipts and `COORDINATION` / `SUBAGENT` messages to consistent title-case headers and fixed-column foldable `▸` expansion without ALL-CAPS prefixes.
- **#D**: Unify all `NoticeBlock` `Error` and `Warning` renders with `SessionEventBlock` (`accent_error` / `warning` left accent rail + bold `✗ ` / `! ` + primary text body).
- **#E**: Recalibrate `NoticeTone::Info` to restrained neutral `text_secondary`; audit and align `show_toast` call sites to semantic `Success` / `Warning` / `Error` / `Info` tones with clean inline icons.

## Non-Goals
- Removing, merging, or rewiring legacy v2 slash commands is tracked as a separate follow-up audit report so the user can explicitly decide per-command removals/merges without mixing scope.
