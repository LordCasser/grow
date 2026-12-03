## Tasks

- [x] 1.1 (#A) 收敛 `CommandKind`（`Session`/`Config`/`Inspect`/`Action`）与 `CommandSource` 展示文案；重构 `slash_dropdown.rs` 为 `/command` 严格左对齐 + 无位移纯背景选中态 + 右侧淡灰单一分类/来源列与窄屏优雅退化；修正 `/docs` 旧 `Build docs` 文案。
- [x] 1.2 (#B/#C/#D) 重构 `NoticeBlock` 视觉语法（去全大写前缀、`NoticeTone::Info` 改中性 `text_secondary`、`Error`/`Warning` 统一左侧彩条与 `✗`/`!`、静默里程碑 `·`/`✓`、带详情项统一折叠体验），同步清理 `transcript_projection.rs` 的 `TurnCompleted` 内部 `prompt_id` 与错误/限流语义映射。
- [x] 1.3 (#E) 升级 `AgentView` Toast 渲染前缀与语义色，梳理并纠偏 `show_toast` 失败/告警/成功调用点的 `NoticeTone`。
- [x] 2.1 运行全量受影响测试（`pager-render`、`pager --lib`、`settings_e2e`、`pager-minimal`、`cli`）、构建并执行实机 PTY 验收、完成 `openspec validate --all --strict --no-interactive` 并记录 `verification.md`。
