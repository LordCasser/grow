# 本机多对话协调：Solaris Conversation 监督树、工作树隔离与事件投影

Grow v3 已全面退役 v2 的跨进程本机 Unix socket / Named Pipe Peer IPC、`crates/codegen/shell` `SessionActor` 以及 `ask_session` / `ask_parent` / `send_subagent_message` / `wait_subagent` 等旧工具。所有主子 Agent 协同统一构建在 **Solaris Agent SDK `Conversation` 单会话多对话监督树**之上，权威行为契约见 [local-coordination](../../openspec/specs/local-coordination/spec.md)。

## 单会话多对话监督树与存储边界

1. **进程与存储隔离**：每个 Grow 会话对应独立目录（`PerSessionDir` + `StorageLockScope::Session`，包含 `journal.jsonl`、`artifacts/`、`index/`、`.lock`、`grow-session.json`）。跨独立 OS 会话进程之间不再暴露隐式模型级互相发现或跨进程 socket 握手，彻底消除 socket 路径长度上限、僵尸 manifest 与跨进程租约竞态。
2. **根对话与子对话拓扑**：会话启动时创建根对话 `"main"`。根对话（或具备派生权限的祖先对话）通过 Solaris 内置 `conversation_spawn` 派生有界子对话，所有父子对话与协同事件统一落盘至同一会话的 `journal.jsonl` 因果日志，崩溃恢复、`/resume`、`/fork` 与 `/trajectory` 因果回放直接读取同一权威事件流，无需第二套协调账本。
3. **根对话专属控制工具**：`ROOT_ONLY_CONTROL_TOOLS`（`worktree_land`、`create_goal`、`update_goal`、`plan_control`、`scheduler_create`、`scheduler_delete`）仅对根对话 `"main"` 开放，子对话无法越权修改主会话计划、目标或工作树合并状态。

## 八项 `conversation_*` 协同原语与生命周期

Grow v3 直接复用 Solaris SDK 提供的八项保留协同原语，不再包装宿主侧轮询工具：

- **`conversation_spawn`**：非阻塞创建子对话（可选初始 `prompt`、`retention`、`model`、`effort`）。
  - **生命周期策略（`retention`）**：只读 Profile（如 `explore`）默认 `ephemeral`，首轮完成后自动永久进入 `closed` 并释放并发槽位；读写或工作树隔离 Profile（如 `coder`、`general-purpose`）默认 `persistent`，回合完成后保持可追问状态，直至显式终止。若需对只读子对话多轮追问，须在创建时显式传入 `retention: "persistent"`。
- **`conversation_delegate`**：向已存在且未关闭、未暂停（非 `closed` / `paused`）的子对话指派正式追踪回合（支持 `artifactRefs`），并在回合完成后触发结构化完成通知。
- **`conversation_configure`**：安全更新严格后代对话的 `model` 或 `effort`（`effort: null` 清除推理强度）。若目标处于 `active`，变更排队至下一安全边界生效；若处于 `idle` / `paused`，原地立即生效。
- **`conversation_observe`**：观测一个或多个子对话状态与结果。`wait: false` 执行非阻塞快照读取；`wait: true` 执行有界阻塞收敛等待（任一目标到达终态或超时即返回），严禁使用 shell `sleep` 或忙轮询替代。等待返回本身不代表子任务成功或已被父对话验收，调用方必须核对返回的 `status`、`acceptsSend` 与实际产物。
- **`conversation_ask`**：对目标对话发起无副作用只读快照咨询（包括已永久 `closed` 的历史子对话）。咨询回答既不唤醒目标前台执行，也不授予任何文件或工具权限。
- **`conversation_send`**：向 `acceptsSend: true` 的非关闭对话投递收件箱消息（`autoWake?: bool`，默认 `true`）。若目标已关闭并返回 `target-closed`，严禁重试 `conversation_send`，应改用 `conversation_ask` 只读回查或重新 `conversation_spawn`。消息接收回执不证明目标已停止写入或释放写边界。
- **`conversation_cancel`**：取消过时或前提失效的子对话当前在途回合。
- **`conversation_terminate`**：永久关闭已完成的 `persistent` 子对话并回收 `maxOpenChildren` 槽位。

## `resolve_spawn` 绑定继承与 Git Worktree 写隔离

`grow-runtime` 在构建 `AgentServerOptions` 时挂载 `srv_opts.resolve_spawn`（`resolve_spawn_metadata`），在每次 `conversation_spawn` 准入阶段同步完成两项职责：

1. **模型与推理强度继承解析**：
   - 省略 `model` / `effort` 时，优先按配置的 `subagent_model` 或父对话当前生效绑定继承，并在目标模型不支持父级 `effort` 时自动校验或收敛；
   - 在非默认模型上显式指定 `effort` 时，调用方需同时显式传入 `model`；传入 `effort: null` 显式清空推理强度。
2. **独立 Git Worktree 物理写隔离与合并闭环**：
   - 当 `isolate_subagent_worktrees` 开启或 Agent frontmatter 声明 `isolation: worktree`（且非只读 Profile）时，`resolve_spawn_metadata` 为子对话分配独立 Git worktree 并记录子对话专属 `effective_cwd`；
   - 工具桥接层通过路径改写与硬围栏（`scope_tool_args_to_cwd` 及写权限校验）将子对话的相对路径与终端执行锚定至其专属 worktree，拒绝越界写父工作区（按绝对路径只读外部 Skill 伴随文件仍允许）；
   - 子对话完成后，根对话通过 `worktree_land(action="diff", conversation_id=...)` 审阅变更，串行调用 `worktree_land(action="apply", conversation_id=...)` 落盘（或 `action="discard"` 丢弃），最后调用 `conversation_terminate(targetId=...)` 释放子对话槽位（仅调用 `conversation_terminate` 不会隐式抹除尚未处理的磁盘 worktree）。

## 父子消息与通信展示

行为契约见 [local-coordination](../../openspec/specs/local-coordination/spec.md) 与 [client-surfaces](../../openspec/specs/client-surfaces/spec.md)。

`grow-runtime` 通过会话级 `WatchStream`（含因果屏障增量合并与 `slow-observer` 快照恢复）订阅 Solaris 监督树事件，并投影为 Schema v7 运行时事件供 Pager TUI 与 Minimal 模式统一渲染：

- **子对话卡片与工具轨迹**：子对话派生、委派回合（`conversation_delegate`）、工具执行进度、模型/强度重配（`conversation_configure`）与终态结果按各自 `conversationId` 独立追踪，不污染根对话 `"main"` 的在途工具计数或前台轮次生命周期。
- **只读咨询与收件箱通信**：`conversation_ask` 的只读快照问答与 `conversation_send` 的跨对话消息均以 Solaris `journal.jsonl` 已提交事件为唯一事实源，不依赖可丢失的 UI 投影文件参与恢复；历史会话重放直接从 `journal.jsonl` 还原完整父子协同轨迹。

## 分层系统提示词装配

协同规则在编译期嵌入的提示词模板与运行时目录装配层分层维护，保持单一职责：

1. **稳定受众层（`crates/codegen/agent/prompts/audience/`）**：
   - `primary.md`：定义主对话全局理解、依赖驱动拆分、写所有权边界与 `<conversation_coordination>` 八项 Solaris 协同原语使用规范；
   - `subagent.md`：定义子对话有界自治、证据化交付、只读咨询边界与最终回复交接规范。
2. **会话目录与行为叠加层（`crates/grow-runtime/src/presets.rs`）**：
   - `build_session_prompt_catalog_in` 发现内置、项目级（`.grow/agents/`）、用户级（`~/.grow/agents/`）与 CLI `--agents` 定义，通过 `subagent_profile_id` 归一化为合法 Solaris Profile ID，并注入工作树隔离约束；
   - `render_available_models_section` 从当前生效的 `cfg.models` 动态生成可用 `provider/model` 与 `reasoningEfforts` 清单；
   - `render_orchestrator_system_prompt` 在 `BehaviorId::Orchestrator` 模式下锁定前台工具集为轻量只读检查、八项 `conversation_*` 原语、`task_board`、`ask_user`、`get_goal`/`update_goal` 与 `worktree_land`，引导前台专注并行编排与串行验收。

## 验证方式

```sh
cargo test -p agent --lib
cargo test -p grow-runtime --lib presets
```
