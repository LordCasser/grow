## Why

Grow 锁定的 Solaris 1.2.0 会准入模糊查询命中的工具。上游已将搜索与准入分离、渐进目录和 Skill 排序正式纳入 tool-conversations@1.3.0。现有的单行结果展示能解读新版回执，但活动分组和子会话仍混淆查询与选择。

## What Changes

- 使用 crates.io 的 solaris-agent 1.3.0 和默认的自动披露策略，保留现有 TLS 装配与会话格式。
- 在主会话、子会话和回放中区分查找与按 names 激活。更新使用指南和开发说明。

## Impact

影响公开依赖、模型采样、Pager 活动显示和端到端验证。没有 SDK 仓库修改或额外本地补丁。
