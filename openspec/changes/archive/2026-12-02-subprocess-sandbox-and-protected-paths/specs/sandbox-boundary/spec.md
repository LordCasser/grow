## MODIFIED Requirements

### Requirement: Process and child boundary
启用 enforce 且平台支持时，Sandbox SHALL 在启动阶段校验并安装子进程沙箱策略，对所有派生的子进程（`bash`、命令型 Hooks、stdio MCP 服务器与 stdio LSP 服务器）按各自 `effective_cwd` 动态施加 OS 内核隔离；子进程对 `$GROW_HOME` SHALL 保持内核级只读（仅在 `effective_cwd` 为 `$GROW_HOME/state/worktrees/sessions/` 下分配的工作树时单独放行该工作树写权限，并自动放行其链接仓库的 `git-common-dir`），宿主进程保留自身状态与 LLM 网络访问能力。

#### Scenario: 启动隔离会话
- **WHEN** 进程选择需执行的 sandbox profile
- **THEN** 校验并安装子进程沙箱策略并作用于所有派生子进程；宿主保留 LLM 网络访问，子进程网络按 profile 策略隔离；未启用 enforce 的构建不承诺内核隔离。

#### Scenario: 启动子进程沙箱策略并阻断子进程改写 GROW_HOME
- **WHEN** 进程以非 `off` 的 enforcing sandbox profile 启动并执行 `bash`、Hook、MCP 或 LSP 子进程
- **THEN** 子进程可读取 `$GROW_HOME` 与写入当前会话 `effective_cwd`（含链接 worktree 及其 `git-common-dir`）与临时目录，但任何向 `$GROW_HOME/config.toml`、`$GROW_HOME/trust.toml`、`$GROW_HOME/bin/` 或 `$GROW_HOME/state/sessions/` 的写入均被操作系统内核拒绝；受限 profile（`read-only` / `strict` / `restrict_network = true`）同时在子进程侧阻断网络访问。

#### Scenario: 宿主进程保留状态写入与多工作区动态切换能力
- **WHEN** 宿主进程在已启用沙箱策略下创建/切换不同工作区会话或派发位于 `state/worktrees/sessions/<id>` 的子代理
- **THEN** 宿主仍可写入 `$GROW_HOME/state/` 与 `$GROW_HOME/logs/`，每个子进程按各自 `effective_cwd` 动态获得对应工作区（或专属工作树）写权限而互不越界。
