# Verification: Extract `/info` Slash Command

## Test Execution
- `cargo test --package pager --lib slash:: -- --test-threads=1` -> **352 passed, 0 failed** (covers `InfoCommand`, `UsageCommand`, `builtin_commands()`, `CommandKind::for_builtin`, `SHELL_RESERVED` collision contract, completion & mode support).
- `cargo test --package pager --lib views::modal:: -- --test-threads=1` -> **12 passed, 0 failed** (covers Command Palette row resolution to registered builtins including `/info`).
- `cargo test --package pager --lib views::prompt_widget::tests -- --test-threads=1` -> **242 passed, 0 failed** (covers dynamic slash command count & completion rendering).
- `cargo test --package pager --lib views::usage_modal:: -- --test-threads=1` -> **12 passed, 0 failed**.
- `cargo test --package pager --lib app::root::dispatch::tests::status -- --test-threads=1` -> **22 passed, 0 failed** (covers `Action::ShowSessionInfo` fullscreen/inline modal + minimal scrollback dispatch).
- `openspec validate --all --strict --no-interactive` -> **19 passed, 0 failed**.

## Contract Checklist
- `/info` is registered in `builtin_commands()`, classified under `CommandKind::Inspect`, reserved in `SHELL_RESERVED`, requires an active session, rejects extra arguments, and dispatches `Action::ShowSessionInfo`.
- `/usage` accepts `""` and `"context"` only; `/usage info` is no longer suggested or accepted.
- Command Palette's `Session Info` item invokes `/info`.
- `crates/codegen/pager/docs/user-guide/04-slash-commands.md` documents `/usage [context]` and `/info`.
