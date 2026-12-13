# 验证记录

- 复现了全屏和 Minimal 将三个直达命令当成未知命令的问题。原来的 `/extensions` 仍能打开。
- Pager 单元测试 `extension_tab_commands_complete_and_dispatch_in_each_mode`、`extensions_dispatches_all_tabs`、`skills_tab_and_same_named_local_skill_survive_catalog_refresh` 通过。覆盖 Fullscreen、Inline、Minimal 的补全和分发，统一入口、错误参数与同名 Skill 的限定访问。
- 用隔离目录、本地模型和真实终端分别运行全屏及 Minimal。输入 `/mcps`、`/skills`、`/hooks`、`/extensions` 后都能看到对应界面。两组均未触发模型请求。
