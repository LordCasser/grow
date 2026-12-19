# 开发指南

本项目遵循 [AGENTS.md](../AGENTS.md) 与 [OpenSpec SDD](../openspec/README.md) 规范驱动开发流程。行为契约以 `openspec/specs/`（及当前进行中的 `openspec/changes/`）为唯一文档权威，不在本文档中重复维护历史补丁流水账。

## 工作区结构（v3）

- **组合根与前端层**：
  - `crates/codegen/cli`：`grow` 可执行文件入口（TUI、`--minimal`、`grow -p` Headless 及本地管理子命令）。
  - `crates/codegen/pager`：Fullscreen TUI 状态机、弹窗、Slash 命令、流式代码块/Diff 聚合与 Headless 输出。排查[思考预览的收起时机](../openspec/specs/client-surfaces/spec.md#requirement-thinking-previews-end-when-a-refolded-thought-finishes)时，从 `ScrollbackState::finish_running_with_time` 跟到活动组的 `member_visible`。
  - `crates/codegen/pager-minimal`：`grow --minimal` 原生终端回滚行内模式。
  - `crates/codegen/pager-render`：终端绘制原语、剪贴板、图片协议与语法/Mermaid 渲染。
  - `crates/codegen/markdown` 负责流式输出和历史回放共用的 Markdown 行布局。代码块的标签显示和正文行范围见[终端展示契约](../openspec/specs/client-surfaces/spec.md#requirement-visible-code-fence-labels-occupy-their-own-line)。
- **宿主编排层**：
  - `crates/grow-runtime`：对接 crates.io 公开包 `solaris-agent`（`v2.0.1`）的薄宿主层，通过 SDK 原生目录区分[工具搜索与准入](../openspec/specs/client-surfaces/spec.md#requirement-discovery-results-reflect-the-conversation-receipt)，使用有界、按流合并的实时事件订阅，支持 Schema v8 原生 `role: "event"`、三模式纯本地确定性 `recall_context` 与 `<unit_spine>` 压缩锚点索引、`usage-statistics@0.4.0`、原生 `BindingFallbackPolicy`、`conversation_delegate`/`conversation_configure`/`conversation_terminate`、单逻辑多协议 Provider 覆写、有界自动重试与结构化上游错误诊断透传、工具参数完整保真与按模型窗口自适应输出配额、异步后台 MCP 编排、三层配置覆盖与热更新监听（详见 [crates/grow-runtime/README.md](../crates/grow-runtime/README.md)）。
- **本地能力模块**：
  - `crates/codegen/tools` / `crates/codegen/agent`：本地文件读写编辑（含 `concise` / `hashline`）、`bash`、`LSP`、`skills`、`web_fetch` 与角色提示组装。
  - `crates/codegen/mcp`：基于 `rmcp` 的非阻塞异步后台 `stdio` + `Streamable HTTP` MCP 客户端池（支持 `tools/list_changed` 动态刷新）。
  - `crates/codegen/hooks` / `crates/codegen/sandbox`：本地命令/HTTP 生命周期 Hooks 与 OS 级沙箱配置。
  - `crates/codegen/fast-worktree` / `crates/codegen/hunk-tracker` / `crates/codegen/ptyctl`：Git worktree 管理、块级变更追踪与 PTY 控制库。

## 常用构建与验证命令

```sh
# 1. OpenSpec 规范严格校验
openspec validate --all --strict --no-interactive

# 2. 核心宿主层单元与全链路 E2E 集成测试
cargo test -p grow-runtime

# 3. 前端与本地能力库单元测试
cargo test -p pager-render --lib
cargo test -p pager --lib
cargo test -p pager --test settings_e2e
cargo test -p pager-minimal
cargo test -p cli --bin grow

# 4. 构建完整 CLI 二进制并执行单进程冒烟检查
cargo build -p cli --bin grow
./target/debug/grow --version
./target/debug/grow doctor
python3 scripts/test_cli_smoke.py --binary target/debug/grow

# 5. CI 与发布契约脚本单测
python3 -m unittest discover -s scripts/tests
```

## 调试与本地可观测性

- 排查 [Goal 查询工具可见性](../openspec/specs/behavior-goal/spec.md#requirement-goal-read-availability-follows-session-state)时，检查会话的 `goalState` 和 `Session::list_tools` 返回的有效状态。子会话创建时的工具表只表示权限上限。
- 排查[实时工具失败详情](../openspec/specs/client-surfaces/spec.md#requirement-live-tool-failures-retain-the-host-explanation)时，按 `callRef` 对照 `LiveToolGateState` 与 Solaris 的工具事件。离线检视只能使用 SDK 写入的回执。
- **思考与工具活动组**的组头与首成员可以共享条目。排查[按键和点击目标](../openspec/specs/client-surfaces/spec.md#requirement-activity-interactions-follow-visible-rows)时，先看 `EntryLayoutInfo::has_group_content`。排查[裁剪和换宽](../openspec/specs/client-surfaces/spec.md#requirement-thinking-layout-preserves-visible-content-across-clipping-and-resize)时，对照 `SelectedEntryArea::skip_rows` 与 `ScrollbackState::capture_scroll_anchor` 的行偏移。
- **排查 Folder Trust**：启动授权、运行时配置和技能发现使用同一份 `$GROW_HOME/trust.toml`。见 [Folder Trust 启动契约](../openspec/specs/configuration-rules/spec.md#requirement-runtime-startup-reads-the-persisted-user-folder-trust-decision)。
- **会话轨迹检视**：在 TUI 中执行 `/trajectory` 或在命令行执行 `grow trajectory <session_id>`，在本地浏览器查看 Solaris `$GROW_HOME/state/sessions/<sid>/journal.jsonl` 的完整因果记录。
- **调试日志**：通过 `--debug` 或 `--debug-file <path>`（或环境变量 `GROW_DEBUG_LOG=1`）开启本地诊断日志；所有会话与诊断数据仅保存在 `$GROW_HOME`（默认 `~/.grow`）本地目录。
- **本地联动调试 `solaris-agent`**：主仓 `Cargo.toml` 直接依赖 crates.io 公开包 `solaris-agent`（Apache-2.0，无需私有密钥或预拉取脚本）。本地需联动修改同级目录 `../solaris-agent/rust` 时，可在命令中临时叠加 Cargo patch 覆写（无需修改已跟踪的 `Cargo.toml`；注意该命令会改写工作区 `Cargo.lock`，提交前请还原 `Cargo.lock`）：
  ```sh
  cargo check --config 'patch.crates-io.solaris-agent.path="../solaris-agent/rust"'
  ```
