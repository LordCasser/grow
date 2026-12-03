## Tasks

- [x] 1. 基于 `docs/grow-icon.png` 生成新版 `80×35` (`grow-big.txt`) 与 `50×22` (`grow-small.txt`) 半朽世界树 + 符文双圆环纯 Braille 字符画资源并视觉核对。
- [x] 2. 更新 `crates/codegen/pager/src/views/welcome/logo.rs`、`crates/codegen/pager/src/app/agent_view/render.rs` 与 `crates/codegen/pager/tests/pty_e2e/common.rs` 中的互斥大/小 Logo motif 断言与注释。
- [x] 3. 在 `crates/codegen/pager/build.rs` 注入 `SOLARIS_CORE_VERSION` 并在欢迎页 `Solaris Core` 后展示 `v<version>`；将欢迎页 `Tip:` / 状态提示槽位迁至英雄区 `Quit` 正下方并修正精确按词折行高度。
- [x] 4. 运行 pager Welcome / Tips / 空状态相关单测、实机 PTY 欢迎页验证与 `openspec validate --all --strict --no-interactive`，记录全部验证结果。
