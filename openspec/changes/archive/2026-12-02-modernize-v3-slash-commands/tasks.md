## Tasks

### P0 — Solaris v3 Runtime Capability & Command Rewiring
- [x] 1.1 在 `grow-runtime` 的 `SessionRuntimeSnapshot` 补充 `available_tools`，在 `ActiveSessionState` 保留 `workflow_tx`，新增 `RuntimeController::execute_workflow_slash_for`、`execute_goal_slash_for` 与 `list_workflows_for`。
- [x] 1.2 在 `pager` 的 `apply_snapshot_to_agent`、`Effect::RefreshAvailableCommands` 与 `RuntimeEvent::SkillsUpdated` 中同步 `available_tools`、`behavior_availability` 及动态 `/<skill>` / `/<workflow>` 命令目录（修好 `/loop`、`/behavior goal`、`/workflow` 与动态技能补全）。
- [x] 1.3 重写 `Effect::ExecuteSlashCommand` 接通 `/goal` 与 `/workflow` 运行时执行并禁止 `_ => None` 吞命令；修复 `Effect::LaunchTrajectory` 透传 `session_id`；解除 `disable_plugins` 对 `/extensions`（MCP / Skills）的误拦截。

### Memory Subsystem Removal
- [x] 2.1 移除 workspace crate `crates/codegen/memory` 以及 `grow-runtime`、`cli`、`pager` 中的全部 memory 依赖、CLI 子命令/参数、tools、sideband flush/dream/remember、`/remember`、`PromptInputMode::Remember`、`MemoryModal`、`SessionEvent::MemorySaved`、`MemorySearchToolCallBlock` 与文档。
- [x] 2.2 清理支撑 crate（`tools`、`agent`、`config-types`、`diagnostics`）中的 memory 工具、后端 trait、`<memory>` prompt 段落、配置字段与日志模块。

### P1 & P2 — Dead Code Cleanup, Catalog Convergence & Docs Rewrite
- [x] 3.1 清理 v2 死代码与空壳命令：移除 `/release-notes`（`FetchChangelog`）、`/share`、`has_session_announcements`、SuperGrok `restricted`、`/recap` 旧 ACP fail-closed 隐藏及幽灵命令表项；将 `/agents` 更名为 `/dashboard`。
- [x] 3.2 按批准方案完成全部命令收敛：合并 `/ask`、`/always-approve`、`/auto` → `/permission`；合并 `/normal`、`/clarify` → `/behavior`；新增 `/goal`；统一 `/workflow`（吸收 `/workflows`、`/workflow-run`）；合并 `/history` → `/resume`；合并 `/context`、`/session-info` → `/usage`；合并 `/mcps`、`/skills`、`/hooks` → `/extensions`；合并 `/view-plan` → `/plan view`；合并 `/shortcuts` → `/help shortcuts`；将 `/compact-mode`、`/timestamps`、`/vim-mode` 收敛至 `/settings`（保留 `/multiline`）。
- [x] 3.3 更新 `docs.rs`（`GROW_DOCS_URL`）、UI 提示文案与 `docs/user-guide/04-slash-commands.md`（同步清理旧品牌/已删命令与注释）。

### Verification
- [x] 4.1 运行全量受影响测试（`config-types`、`diagnostics`、`tools`、`agent`、`grow-runtime`、`pager-render`、`pager --lib`、`settings_e2e`、`pager-minimal`、`cli`）、构建 `grow`、执行实机 PTY 验收与 `openspec validate --all --strict --no-interactive`，记录结果至 `verification.md`。
