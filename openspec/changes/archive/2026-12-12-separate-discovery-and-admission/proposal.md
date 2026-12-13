## Why

Solaris 的 search_tools 提供结构化 tools 和 admitted，Pager 仍按旧 results[].tools[] 解码，成功命中可能显示为零。批量选择、模糊发现和实际准入也应能区分。Skill 搜索只展示关键词，已有的总数无法直接观察。

## What Changes

- 在 grow-runtime 提供搜索回执的唯一展示解释，Pager 的实时和回放路径复用。
- 显示搜索范围、总数、返回页、实际准入及显式 names 选择。区分进行中、无结果、数据不可用与失败。
- 与 Solaris 的渐进目录、选择性准入和统一排序联调，不在宿主维护第二套目录。

## Impact

影响 grow-runtime、Pager 及开发说明。Solaris 公开包当前为 1.2.0，跨仓协议演进在 Solaris 同名 change 处理。本地通过开发指南的 Cargo patch 联调。
