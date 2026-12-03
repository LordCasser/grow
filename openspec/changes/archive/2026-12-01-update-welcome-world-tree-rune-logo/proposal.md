# Change: Polish welcome emblem, Solaris Core version badge, and tip placement

## Why

1. v3.0 阶段替换的几何节点树 + 轨道环字符画削弱了 Grow 原有“半朽世界树”的视觉辨识度，需要回归 `docs/grow-icon.png` 的半朽世界树本体并在外围增加一圈符文双圆环。
2. 欢迎页右侧 `Solaris Core` 未展示当前链接的 `solaris-agent` SDK 版本号，不利于识别运行时内核版本。
3. 欢迎页底部 `Tip:`（及二次确认/更新提示）孤立在终端最左下角，与右侧菜单区视觉割裂，且在宽屏下跨度过大；移至 `Quit` 正下方与菜单对齐更聚焦自然。

## What Changes

- 重新生成 `crates/codegen/pager/assets/logo/grow-big.txt`（80×35，纯 `U+2800..U+28FF`）与 `grow-small.txt`（50×22，纯 `U+2800..U+28FF`）：原版半朽世界树 + 外围双圆环径向 Elder Futhark 符文圈，并同步更新 `logo.rs`、`agent_view/render.rs`、`tests/pty_e2e/common.rs` 的互斥 motif 校验。
- 在 `crates/codegen/pager/build.rs` 中自动解析工作区 `Cargo.lock` 内的 `solaris-agent` 版本并注入编译期环境变量 `SOLARIS_CORE_VERSION`；欢迎页 `VersionBadgeMode::HeroInline` 在宽度允许时渲染 `Solaris Core v<version>`。
- 在 `crates/codegen/pager/src/views/welcome/hero.rs` 与 `mod.rs` 中将 `hero.tip` 槽位（含 `pending_hint` / `pending_update_version` / `Tip:`）迁入英雄区文字栏 `Quit` 正下方（空 1 行、与菜单左对齐、宽度上限 47 列以对齐快捷键右边界），并在 `tips/render.rs` 使用按词折行的精确行数计算 `wrapped_line_count`。

## Impact

仅涉及欢迎页视觉资源、展示布局与编译期版本元数据注入，不改变既有业务行为契约与持久化协议，故设置 `skip_specs: true`，不修改 `openspec/specs/`。
