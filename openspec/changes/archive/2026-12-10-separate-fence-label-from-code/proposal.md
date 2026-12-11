## Why
Pager 的主题显示代码块语言标签；合法 Markdown 中起始围栏的换行被隐藏，导致 bash 和第一行命令显示成 bashgemini-proxy。

## What Changes
在显示语言标签时保留它与代码正文之间的行边界。范围为 Markdown 展示和对应的输出行映射。
