## ADDED Requirements

### Requirement: Thinking previews end when a refolded thought finishes

Pager SHALL 在思考结束时将用户已收回的短预览转成完成态的折叠显示。用户保持展开的正文 SHALL 继续展开。

#### Scenario: 收起思考后同组开始下一段
- **WHEN** 在折叠的活动组中展开正在输出的思考，再收回到短预览，随后该思考结束并开始下一段思考
- **THEN** 保留组摘要与新思考的预览，旧思考不占预览行，展开组仍可查看其耗时和正文。

#### Scenario: 保持单项展开
- **WHEN** 用户展开运行中的思考并保持展开直至完成
- **THEN** 完成后仍能看到该项完整正文。
