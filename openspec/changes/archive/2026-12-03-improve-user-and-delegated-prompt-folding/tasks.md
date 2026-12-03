## Tasks

- [x] Redesign `UserPromptBlock` folding in `crates/codegen/pager/src/scrollback/blocks/user.rs` (compact 2-line delegated collapse with width-aware `▸`/`▾`/`↳` header + exact `+N lines`, dedicated `▸ +N lines` / `▾ Collapse` footer for ordinary long prompts, exact visual hidden-line counting, and full `ctx.max_lines` compliance).
- [x] Align collapsed `UserPromptBlock` height estimation in `crates/codegen/pager/src/scrollback/wrappers/entry_renderer.rs` and sticky-header vpad budget in `crates/codegen/pager/src/scrollback/scrollback_pane.rs`.
- [x] Update existing unit tests and add targeted regression tests covering delegated 2-line collapse, narrow header clamping, ordinary prompt disclosure footer, exact wrapped hidden-line count, and sticky-header pinning without clipping.
- [x] Run `pager --lib` unit tests, rebuild `./target/release/grow`, run PTY E2E smoke tests, record `verification.md`, strictly validate, and archive.
