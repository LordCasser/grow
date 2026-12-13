## Decisions

用现有 ExtensionsTab 表示直达命令，统一名称、用途和选项卡。命令注册表负责补全、模式过滤、内置优先和同名本地 Skill 限定。`/extensions` 和三个直达命令共用 OpenExtensionsModal 动作。沿用默认的双模式支持及现有 Minimal 渲染，MCP 列表显示在输入框下方，Skills 与 Hooks 使用扩展弹窗。

## Validation

核对三个命令在 Fullscreen、Inline 和 Minimal 中的菜单及分发，保留 `/extensions` 参数错误和其他已移除命令的回归检查，并检查同名 Skill 在刷新后仍可通过限定名称找到。
