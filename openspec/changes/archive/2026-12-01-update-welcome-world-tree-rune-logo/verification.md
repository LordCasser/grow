# Verification: update-welcome-world-tree-rune-logo

## Asset & Build Metadata Invariants

- `crates/codegen/pager/assets/logo/grow-big.txt`: 80 cols × 35 rows（8,435 bytes），100% 纯 Unicode Braille (`U+2800..U+28FF`)；大号互斥指纹 `⠹⢿⣿⣿⣿⣿⣿⣯⣿⣿⣿⡿⠁`。
- `crates/codegen/pager/assets/logo/grow-small.txt`: 50 cols × 22 rows（3,322 bytes），100% 纯 Unicode Braille (`U+2800..U+28FF`)；小号互斥指纹 `⠠⣤⣼⣿⢿⣿⣿⡿⣿⣶⣤⡤`。
- `crates/codegen/pager/build.rs`: 从 `Cargo.lock` 解析 `solaris-agent` 版本并输出 `cargo:rustc-env=SOLARIS_CORE_VERSION=0.10.1`（监听 `Cargo.lock` 与 `SOLARIS_CORE_VERSION` 环境变量变化）。

## Test Runs

- `cargo test --offline -p pager --lib views::welcome::`: **53 passed, 0 failed**（含新增 `hero_tip_sits_below_menu_aligned_with_text_column`、`home_page_renders_solaris_core_version_and_tip_below_quit`）。
- `cargo test --offline -p pager --lib tips::`: **54 passed, 0 failed**。
- `cargo test --offline -p pager --lib empty_state_logo_tests`: **6 passed, 0 failed**。
- `cargo build --offline --bin grow` + 隔离 `GROW_HOME` 真机 PTY 欢迎页渲染实测：
  - `120×50`：小号 `50×22` 符文世界树正常渲染、无大号指纹；
  - `180×50`：大号 `80×35` 符文世界树正常渲染、`Grow  v3.0.0  ·  Solaris Core v0.10.1`（row 20）、`Quit ... ctrl+q`（row 27）、`Tip:`（row 29，与 `Quit` 完全左对齐且宽度收敛在快捷键右边界内）。
- `openspec validate --all --strict --no-interactive`: **21 passed, 0 failed**。
