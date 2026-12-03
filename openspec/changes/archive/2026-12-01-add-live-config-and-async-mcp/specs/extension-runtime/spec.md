## ADDED Requirements

### Requirement: Non-blocking background MCP initialization and dynamic tool groups
`McpPool` 和 `RuntimeController` SHALL 在后台并发初始化启用的 MCP server，会话创建与加载 SHALL 不阻塞等待 MCP 握手完成；已就绪或后续就绪的 MCP server SHALL 按独立动态工具组（`mcp:<server>`）通过 Solaris `update_surface` 热注入当前会话工具池，并在连接进度或 `notifications/tools/list_changed` 到达时推送实时状态事件。

#### Scenario: 会话立即打开且 MCP 后台就绪后动态生效
- **WHEN** 用户创建或加载会话，同时某启用的 MCP server 尚在后台握手中
- **THEN** 会话立即返回且可输入，状态栏展示后台 MCP 连接进度；当该 server 握手完成后，其工具经动态工具组热注入当前会话并在 `session.list_tools()` 中可见，无需重启会话。

#### Scenario: 服务端推送工具列表变更
- **WHEN** 已连接的 MCP server 发出 `notifications/tools/list_changed`
- **THEN** `McpPool` 刷新该 server 的工具目录并发出 `ToolsListChanged` 事件，`RuntimeController` 增量更新对应 Solaris `tool_groups` 条目而不中断其他工具组或会话历史。

### Requirement: Scoped extension enablement with ephemeral session overlay
MCP server、MCP tool、Skill 与 Hook 的启用/禁用操作 SHALL 支持明确区分 `SessionMemory`（仅当前会话内存生效）与 `GlobalDisk`（原子落盘到配置文件）两种作用域，以及重置回 `Inherit`（恢复继承全局配置）；`SessionMemory` 覆盖 SHALL 不写入磁盘配置文件或会话持久化文件，SHALL 在会话关闭重开或进程重启后失效，且 SHALL 在 `/fork` 时复制继承到子会话。

#### Scenario: 仅当前会话禁用 MCP server
- **WHEN** 用户以 `SessionMemory` 作用域禁用某个全局启用的 MCP server
- **THEN** 该 server 在当前会话立即通过 Solaris `OverrideScope::Memory` 变为禁用并断开空闲连接，磁盘 `config.toml` 保持不变；重新加载配置或外部热更新不抹除该会话覆盖，而关闭重开会话或重启进程后恢复全局启用状态。

#### Scenario: 全局禁用 MCP server 并清理冗余会话覆盖
- **WHEN** 用户对已存在会话覆盖的 MCP server 以 `GlobalDisk` 作用域执行启用或禁用
- **THEN** 变更原子写入所属配置文件、触发回声抑制避免重复重载，同时清除当前会话中对应的内存覆盖键并使其来源回归 `Disk`。

#### Scenario: Fork 会话继承父会话内存覆盖
- **WHEN** 父会话存在 `SessionMemory` 级别的 MCP/Skill/Hook 覆盖并执行 `/fork`
- **THEN** 新打开的子会话继承与父会话相同的内存覆盖状态，且子会话后续修改覆盖不影响磁盘配置。

#### Scenario: 复用当前活跃会话时保留内存覆盖并校验存活
- **WHEN** 客户端对当前已打开且 Solaris 内核仍处于存活状态的 `session_id` 调用 `load_session`（例如 `/fork` 后的界面跟进加载）
- **THEN** `RuntimeController` 直接复用当前活跃会话句柄并保留其内存覆盖，不触发关闭重开；若该会话已在 Solaris 侧关闭或失效，则清理旧句柄并从磁盘重新打开（清除易失内存覆盖）。
