## ADDED Requirements

### Requirement: Visible code fence labels occupy their own line
Pager 的 Markdown 渲染器 SHALL 将可见的围栏语言标签按原始起始围栏行的标签字节区间显示在其自己的行，正文行范围仅包含代码；当闭合的 `mermaid` 围栏成功渲染为内联图形时，渲染器 SHALL 隐藏起始 `mermaid` 标签行，不在图形上方残留多余标签文本。

#### Scenario: 带语言标签的单行命令
- **WHEN** 在实时输出或回放中渲染带 bash 标签且正文为 gemini-proxy 的代码块（或带转义/HTML 实体标签的代码块）
- **THEN** 标签与命令分别占一行，正文行范围和代码内容均不包含标签。

#### Scenario: 隐藏或省略语言标签及内联 Mermaid 图形
- **WHEN** 当前样式隐藏语言标签、围栏没有标签，或闭合的 `mermaid` 围栏已渲染为内联图形
- **THEN** 正文或图形之前不产生额外的标签行。
