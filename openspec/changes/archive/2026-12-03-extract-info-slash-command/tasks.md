# Tasks: Extract `/info` Slash Command

- [x] Add `InfoCommand` (`/info`) in `crates/codegen/pager/src/slash/commands/info.rs`
- [x] Narrow `UsageCommand` in `crates/codegen/pager/src/slash/commands/usage.rs` to `/usage [context]`
- [x] Register `InfoCommand` in `builtin_commands()`, `CommandKind::for_builtin`, and `SHELL_RESERVED`, and update slash unit tests
- [x] Update Command Palette entry (`views/modal.rs`), modal comments (`views/usage_modal.rs`), and slash docs (`04-slash-commands.md`)
- [x] Run targeted and full `pager` unit tests, `openspec validate --all --strict --no-interactive`, record `verification.md`, archive change, and rebuild `target/release/grow`
