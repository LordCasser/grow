## Why

Grow v3 把三个扩展管理命令合并进 `/extensions`。现行命令目录规范禁止顶层入口，但弹窗作用域规范、快捷键提示和使用指南仍引导用户输入 `/mcps`、`/skills`、`/hooks`。直接输入时无法打开预期页面，也无法在菜单里找到它们。

## What Changes

恢复这三个可补全的直达命令，保留 `/extensions [mcps|skills|hooks]`。两种写法共用已有扩展页面、加载流程及权限边界。

## Impact

只涉及 Pager 内置命令目录、测试与说明。其余已移除的命令保持原状。
