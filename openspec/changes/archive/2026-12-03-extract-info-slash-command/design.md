# Design: Extract `/info` Slash Command

## Architecture
- `InfoCommand` (`crates/codegen/pager/src/slash/commands/info.rs`):
  - `name`: `"info"`
  - `description`: `"Show current session metadata and model info"`
  - `usage`: `"/info"`
  - `session_scoped`: `true`
  - `run`: rejects non-empty extra arguments with `"Usage: /info"`, requires `ctx.session_id.is_some()` (otherwise `"No active session"`), and returns `CommandResult::Action(Action::ShowSessionInfo)`.
- `UsageCommand` (`crates/codegen/pager/src/slash/commands/usage.rs`):
  - `description`: `"View usage or context breakdown"`
  - `usage`: `"/usage [context]"`
  - `arg_placeholder`: `Some("[context]")`
  - `suggest_args`: suggests only `"context"`.
  - `run`: `""` -> `Action::ShowUsage`, `"context"` -> `Action::ShowContextInfo` (requiring active session), any other argument (including `"info"`) -> error `"Unknown argument: {arg}. Use /usage or /usage context"`.
- Display Layer:
  - Reuse the existing `Action::ShowSessionInfo` dispatcher (`dispatch_show_session_info`), which opens `UsageModalTab::SessionInfo` in fullscreen/inline mode (still allowing Tab switching across Usage / Context / Session Info) and prints the session info block in minimal mode. No new modal or action variant is added.
- Command Palette & Metadata:
  - `CommandKind::for_builtin("info")` -> `Some(CommandKind::Inspect)`.
  - `views/modal.rs` palette entry `"Session Info"` uses shortcut `"/info"` and `PaletteCommand::SlashCommand("/info".into())`.
  - `slash/commands/mod.rs` adds `"info"` to `SHELL_RESERVED` and registers `InfoCommand` in `builtin_commands()`.
