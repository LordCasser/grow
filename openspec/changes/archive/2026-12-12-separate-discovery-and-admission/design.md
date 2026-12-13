## Decisions

Solaris 独占有效工具池、Skill 目录、披露预算、检索排序、准入记录与恢复。Grow 传入现有 MCP 动态工具组和 Skill 定义。使用 SDK 现有 tools、admitted 和 Skill matches，新增 totalMatched 有值时展示完整总数。没有总数时只报告已返回条目数量。无有效回执不推断零命中。保持 search_skills 的系统动作分类与 load_skill 的独立状态。

实时数据从 RuntimeEvent.ToolCallState 的 raw_output 到达 tracker，历史投影会把 result_text 解码为相同 JSON。两条路径在同一处消费 grow-runtime 的展示解析，避免根据 content 文本猜测旧分组格式。折叠、展开、查看与复制应使用同一计数语义。

## Validation

以 Solaris 的真实回执形状覆盖原有误报、分页、歧义、重复选择、空结果、终态缺回执、进行中与错误。使用本地 SDK 的受控请求验证模型收到的目录和选择结果，仅使用中性示例工具。
