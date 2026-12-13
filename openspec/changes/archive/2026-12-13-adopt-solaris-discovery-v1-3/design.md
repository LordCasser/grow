## Decisions

继续用 ToolPoolConfig::dynamic 与 SkillDisclosureMode::Auto。Solaris 1.3.0 通过当前会话的有效工具池生成有界目录，对全部候选排序，在明确选择、完整名或作用域内唯一短名精确匹配时记录准入。Grow 只消费公开请求和结构化回执。对历史无 totalMatched 的工具页仍可直接展示返回条数。

Pager 根据 names 数组识别显式选择，与普通查询共用工具回执。连续活动组内分别统计查询次数和激活请求次数，批次中包含多个工具名时只统计一次请求。主会话、子会话及 Dashboard 均区分这两种动作。保留 Skill 系统动作和直接 MCP 调用的现有分类。

## Verification

使用锁定的 registry 包、本机 stdio MCP 和脚本模型检查目录、失败批次、查询、选择以及后续工具定义。用超过宿主预算的 Skill 目录检查排序与分页，复验实时事件、历史和 CLI。
