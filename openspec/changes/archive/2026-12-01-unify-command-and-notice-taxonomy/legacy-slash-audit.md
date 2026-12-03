# Grow v3 (Solaris Core) 斜杠命令遗留审计与更新方案

> 审计范围：`crates/codegen/pager/src/slash/commands/`（66 个 builtin，60 个文件，0 生产别名）、`crates/codegen/pager/src/app/root/dispatch/`、`crates/codegen/pager/src/app/root/effects/`、`crates/codegen/pager/src/app/runtime_handler.rs`、`crates/grow-runtime/src/` 与内嵌用户文档 `docs/user-guide/04-slash-commands.md`。

## 0. 盘点总览

- **Pager Builtin 命令**：共 **66** 个（`crates/codegen/pager/src/slash/commands/mod.rs:73-144`）：
  - `ModeSupport::Both` 默认可见：**50** 个（含 `/auto`、`/recap`、`/workflow`、`/hooks`）
  - `ModeSupport::Both` 条件隐藏：**4** 个 — `/cd`（仅 Dashboard）、`/toggle-mouse-reporting`（配置开关）、`/debug`（仅 debug 构建列出）、`/loop`（依赖 `scheduler_create` 工具门控，**v3 实际永久不可见**）
  - `ModeSupport::FullscreenOnly`：**9** 个 — `/agents`、`/find`、`/jump`、`/minimal`、`/theme`、`/timeline`、`/tutorial`、`/workflows`、`/workflow-run`
  - `ModeSupport::MinimalOnly`：**3** 个 — `/edit-prompt`、`/expand`、`/fullscreen`
- **Runtime / ACP 动态广播命令**：Grow v3 当前实际广播 **0** 个。
  - `crates/grow-runtime/src/` 未发送 `AvailableCommand`；`event_loop.rs:777` 初始化空列表；`Effect::RefreshAvailableCommands`（`effects/mod.rs:2709-2719`）恒返回空 `Vec`；`runtime_handler.rs` 对 `available_commands`、`available_tools`、`behavior_availability` 均为 **0 写入**。
  - 这导致依赖 v2 ACP 动态广播的 `/<skill>`、`/<workflow>`、`/goal`、`/loop`、`/behavior goal` 在 Solaris v3 整体断链。

---

## 1. 建议下线 / 移除（v2 遗留、已失效或死代码）

| 命令 / 遗留入口 | 源码证据 | 现状问题 | 更新建议 |
|---|---|---|---|
| `/release-notes` | `slash/commands/release_notes.rs:9-35`<br>`app/root/effects/mod.rs:1816-1823` | 读取 `~/.grow/changelog.md`，但 `Effect::FetchChangelog` 已退化为空壳恒返回 `None`，全仓无写入路径；执行恒报 `"No release notes available (offline)."` | **移除**（删除命令及 `FetchChangelog` 死分支），或改为内嵌 `CHANGELOG.md` / 跳转 GitHub Releases |
| `/memory`（`Action::OpenMemoryModal` 遗留路径） | `app/root/dispatch/router.rs:1243-1257`<br>`app/root/dispatch/prompt.rs:849-850`<br>`app/agent_view/input.rs:450` | 无 builtin 也无 runtime 广播；但 `OpenMemoryModal` 会直接通过 `SendPrompt` 把纯文本 `"/memory"` 发给 LLM，`pending_memory_browse` 永不触发 | **移除**脏 prompt 注入与死状态机；如需记忆浏览，改为本地 modal 直读 `MemoryStorage` |
| 死代码：`/share`、`set_share_visible` | `slash/registry.rs:148-152, 376-390` | 默认隐藏 `"share"` 并暴露开关，但无命令文件、生产零调用 | **移除** |
| 死代码：`/announcements`、`has_session_announcements` | `slash/command.rs:222-223`<br>`slash/mod.rs:276-277, 358-364, 412` | v2 云端公告遗留，无实现且恒为 `false` | **移除** |
| 死代码：`set_restricted_commands`（SuperGrok 付费墙） | `slash/registry.rs:107, 220-288` | 注释注明 SuperGrok upsell，生产零调用 | **移除** |
| 幽灵映射：`"vim"`、`"dashboard"`、`"chat"`、`"cloud"` | `slash/command.rs:56, 66`<br>`slash/commands/mod.rs:252-253` | 未注册的旧名（实际为 `vim-mode` / `agents`）与已删除的 `chat` / `cloud` 仍残留在分类表或保留字表中 | **清理**，令 `CommandKind::for_builtin` 与 `builtin_commands()` 严格一一对应 |

---

## 2. 建议合并 / 收敛（入口重复或碎片化）

### 2.1 强烈建议合并

| 命令 | 源码证据 | 重叠问题 | 建议落点 |
|---|---|---|---|
| `/ask`, `/always-approve`, `/auto`（3 个） | `permission.rs:77-95`, `always_approve.rs:12-38`, `auto.rs:14-38` | 与 `/permission [ask\|auto\|always-approve]` 完全等价，徒增顶层命令噪音 | **合并至 `/permission`**（保留参数补全 + Picker + `Shift+Tab`） |
| `/normal`, `/clarify`（2 个） | `behavior.rs:139-181` | 与 `/behavior normal`、`/behavior clarify` 完全等价，且 `BehaviorShortcutCommand::usage()` 漏写前导 `/` | **合并至 `/behavior`**（保留支持 `[prompt]` 一步切换并发送的 `/plan`、`/workflow`） |
| `/workflow-run` | `workflow_run.rs:42-57` | 无参及 bare `pause/resume/stop` 与 `/workflows` 100% 重复；带参路径在 v3 静默失效 | **与 `/workflow` / `/workflows` 统一收敛**为单一命名空间（如 `/workflow [list\|run\|pause\|resume\|stop]`） |
| `/history`（无参）vs `/resume` | `history.rs:26-34`, `resume.rs:21-24` | 无参 `/history` 与 `/resume` 均派发完全相同的 `ShowSessionPicker { query: "" }` | 将会话全文搜索 `[query]` 并入 `/resume [query]`，`/history` 仅保留 `--prompts` 或直接下线 |

### 2.2 可选精简（同弹窗多入口 / 单项布尔开关）

| 命令组 | 源码证据 | 重叠说明 | 建议 |
|---|---|---|---|
| `/usage`, `/context`, `/session-info` | `usage.rs`, `context.rs`, `session_info.rs`, `dispatch/status.rs:20-123` | Fullscreen 下打开同一个 3-Tab `ActiveModal::Usage`，仅初始 Tab 不同 | 可收敛 `/session-info` 到 `/usage info`；Minimal 模式按需保留 `/usage` 与 `/context` |
| `/hooks`, `/skills`, `/mcps` | `mcps.rs:6-71` | 打开同一个 3-Tab `ExtensionsModal` | 高频入口可保留，但必须修复三者 `disable_plugins` 门控不一致 Bug |
| `/compact-mode`, `/timestamps`, `/vim-mode`, `/multiline` | `compact_mode.rs`, `timestamps.rs`, `vim_mode.rs`, `multiline.rs` | 均为 `/settings` 已有布尔项 | 建议保留高频 `/multiline`，其余 3 项可下沉 `/settings` |
| `/help` vs `/shortcuts` | `help.rs:13-28`, `shortcuts.rs:9-24` | `/help` 打开命令面板但文案写“命令与快捷键”，易与 `/shortcuts` 混淆 | 收窄 `/help` 文案，或在 `/help` 内整合快捷键表后下线 `/shortcuts` |
| `/view-plan` vs `/plan` | `view_plan.rs:9-28`, `plan.rs:14-50` | 仅打开当前计划预览 | 可合并为 `/plan view` 或低优先级保留 |

---

## 3. 需要修复实现或更新文案（与 Solaris v3 脱节 / 静默失效 / 旧品牌）

| 命令 / 机制 | 源码证据 | 根因 | 修复方案 |
|---|---|---|---|
| **`/loop`**（永久不可用） | `loop_cmd.rs:72`, `registry.rs:161, 295-304`, `grow-runtime/src/tools.rs:850` | 依赖 `available_tools` 包含 `scheduler_create`；Solaris runtime 已注册该工具，但 `runtime_handler.rs` 从未写入 `session.available_tools`，导致 fail-closed 永久隐藏且执行报 Unknown | 在 `runtime_handler.rs` 会话打开/加载/刷新时同步 `rt.active_session_tools_for(...)` 到 `agent.session.available_tools` |
| **`/workflow-run <name>` 及 pause/resume/stop**（静默 No-op） | `workflow_run.rs:51-56`, `effects/mod.rs:2621-2649`, `workflows_overlay.rs:23,34`, `dashboard.rs:1731-1738` | 发出的 `HostCommand("/workflow-run ...")` 落入 `Effect::ExecuteSlashCommand` 的 `_ => None`，静默吞掉；连带破坏 Workflow 面板/Dashboard 的暂停/继续/停止按钮 | 直接对接 `RuntimeController` / `workflow_host.rs:358` 的 `WorkflowCommand`；`ExecuteSlashCommand` 禁止 `_ => None` 静默吞未知命令 |
| **`/behavior goal` 与 `/goal`**（不可用 + 静默 No-op） | `behavior.rs:124-135`, `agent_view/session.rs:39-56`, `dispatch/turn.rs:260-267`, `grow-runtime/src/controller.rs:2862, 5298` | `grow-runtime` 已实现 `GoalState` / `set_goal_for`，但 `tracker.behavior_availability` 从未填充（导致 `/behavior goal` 恒报不可用），`/goal` 未注册也未广播，中断弹窗的 `/goal pause` 落入 `_ => None` | 在 `runtime_handler.rs` 注入 Solaris `behavior_availability`（开启 Goal/Workflow），并将 `/goal` 作为正规 builtin 或完整接入 `RuntimeController` |
| **`/flush` & `/dream`**（双 Bug 不可用） | `effects/mod.rs:2629-2641`, `grow-runtime/src/controller.rs:2536, 2551` | ① 未注册也未广播；② `effects/mod.rs:2629` 匹配 `"flush" \| "dream"` 未剥离前导 `/`，而 `HostCommandRequest` 恒带 `/`（`acp_command.rs:174`），永远无法命中 | 显式注册 builtin 或广播并改用强类型 `Effect`（同时修复前导 `/` 解析），执行后推送结果 Notice |
| **动态 `/<skill>` 与 `/<workflow>` 命令** | `effects/mod.rs:2709-2719`, `runtime_handler.rs:2092` | `RefreshAvailableCommands` 恒返回空 `Vec`，`SkillsUpdated` 只刷新 `/skills` modal 而不刷新 `session.available_commands`，用户技能无法通过 `/` 补全调用 | 基于 `rt.list_skills_with_overrides_for` 与 workflow 发现构造 `AvailableCommand` 并回写 `session.available_commands` |
| **`/trajectory` 忽略 `session_id`** | `effects/mod.rs:539-551`, `grow-runtime/src/controller.rs:2565` | `Effect::LaunchTrajectory` 丢弃 `session_id: _`，误调 `start_trajectory_viewer()` 而非 `start_trajectory_viewer_for(Some(session_id))` | 1 行改为 `rt.start_trajectory_viewer_for(Some(session_id.0.as_ref())).await` |
| **`/docs` 及内嵌 `04-slash-commands.md`** | `slash/commands/docs.rs:1,11,13`, `docs/user-guide/04-slash-commands.md` | 常量仍名 `BUILD_DOCS_URL`；内嵌文档仍包含旧链接 `https://docs.example.com/build/overview`、已删命令 `/plugins` / `/marketplace` / `/privacy` / `/dashboard` 及错误参数描述 | 改名 `GROW_DOCS_URL`，按 v3 实际命令面重写 `04-slash-commands.md` 并清理残留注释 |
| **`/agents` 与 `/dashboard` 命名漂移** | `slash/commands/dashboard.rs:24-45`, `slash/registry.rs:392`, `slash/command.rs:66` | 文件叫 `dashboard.rs`、注册名叫 `agents`，与 `/agent`、`/config-agents` 三重撞词，文档仍多处写 `/dashboard` | 统一命名（推荐对外明确为 `/dashboard` 或彻底清理 `/dashboard` 残留并拉开三者文案区分） |
| **`/hooks`, `/skills`, `/mcps` 门控不一致** | `mcps.rs:6-71`, `registry.rs:331-345`, `dispatch/router.rs:600-605` | `disable_plugins` 仅隐藏 `/hooks`，但 `router.rs` 拦截全部 `OpenExtensionsModal`，导致 `/skills`、`/mcps` 可见却静默无反应 | 解耦废弃的 `disable_plugins` 与 MCP / Skills 独立域，或三者可见性与执行门控严格一致 |
| **`/workflow` 偶发可用 & `/recap` 旧 ACP 门控** | `session/mod.rs:1792-1804`, `registry.rs:145, 401-405`, `event_loop.rs:868` | `/workflow` 仅靠 `available_tools.is_none()` 兜底可见；`/recap` 虽在启动时无条件开启但仍保留旧 ACP `sessionRecap` 隐藏状态 | `/workflow` 改走显式 `behavior_availability`；`/recap` 移除旧 ACP fail-closed 门控 |
| **`/session-info` 旧注释** | `app/root/dispatch/status.rs:15` | 注释仍写 `x.ai/session/info` | 更新为 Solaris `RuntimeController::snapshot_for` |

---

## 4. 核心健康命令（38 个，建议直接保留）

- **会话生命周期 (9)**：`/new`, `/resume`, `/fork`, `/delete`, `/rename`, `/home`, `/quit`, `/cd`, `/rewind`
- **上下文与交互 (4)**：`/compact`, `/btw`, `/remember`, `/plan`
- **模型与 Agent (4)**：`/model`, `/effort`, `/agent`, `/config-agents`
- **权限主入口 (1)**：`/permission`
- **导出与导航 (6)**：`/copy`, `/export`, `/transcript`, `/find`, `/jump`, `/timeline`
- **屏幕模式与 Minimal 专属 (4)**：`/minimal`, `/fullscreen`, `/expand`, `/edit-prompt`
- **实时状态面板 (3)**：`/queue`, `/tasks`, `/workflows`
- **配置与诊断 (7)**：`/settings`, `/theme`, `/doctor`, `/feedback`, `/tutorial`, `/toggle-mouse-reporting`, `/debug`

---

## 5. 推荐分期实施路径（拆分为独立 OpenSpec Change）

1. **P0 — 修复 Solaris v3 断链能力**：打通 `available_tools` / `available_commands` / `behavior_availability` 同步（修好 `/loop`、`/behavior goal`、动态 `/<skill>` 与 `/<workflow>`）；重写 `ExecuteSlashCommand` 接通 `RuntimeController`（修好 `/workflow-run`、`/goal`、`/flush`、`/dream`）；修复 `/trajectory` `session_id` 丢失与 `disable_plugins` 门控不一致。
2. **P1 — 清理死命令与过期文档**：移除/重写 `/release-notes`，清理 `/memory` 脏 prompt 注入、`/share`、`/announcements`、`SuperGrok/restricted`、幽灵命令表项，并重写 `docs/user-guide/04-slash-commands.md`。
3. **P2 — 命令面收敛瘦身**：按用户确认结果合并 `/ask`、`/always-approve`、`/auto` → `/permission`，合并 `/normal`、`/clarify` → `/behavior`，整合 `/workflow` 家族与 `/resume` / `/history` 边界。
