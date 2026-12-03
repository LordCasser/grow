## MODIFIED Requirements

### Requirement: Scoped extension enablement with ephemeral session overlay
MCP server、MCP tool、内置核心工具、Skill 与 Hook 的启用/禁用操作 SHALL 明确区分 `Session`（仅当前会话生效，不写入磁盘配置文件）与 `GlobalDisk`（原子落盘到配置文件）两种作用域，以及重置回 `Inherit`（恢复继承全局配置）。对于 MCP server（`mcp:<server>`）、MCP tool 与内置核心工具，`Session` 作用域 SHALL 通过 Solaris 分支级 `OverrideScope::Session` 持久化于会话日志中，在 `--resume`、`/fork` 与 `/rewind` 后保持一致且不修改 `config.toml`；重新打开或回退会话时 SHALL 从 `session.overrides().session` 回填 `SessionOverlay` 并驱动 `McpPool` 按需连接全局禁用但本会话启用的 MCP server。Skills 与 Hooks 仍由宿主 `SessionOverlay` 承接当前会话覆盖并在 `/fork` 时继承；Skills 保持 Solaris 纯内存注入而不引入 `SkillLoader`。

#### Scenario: 仅当前会话禁用 MCP server
- **WHEN** 用户以 `Session` 作用域禁用某个全局启用的 MCP server，或启用某个全局禁用的 MCP server
- **THEN** 变更写入 Solaris `OverrideScope::Session`（并清除 `OverrideScope::Memory` 遮蔽）而不修改磁盘 `config.toml`；重新加载配置或外部热更新不抹除该会话覆盖，关闭重开会话（`--resume`）后 `SessionOverlay` 从 `session.overrides().session` 自动回填，被本会话启用的 MCP server 自动触发 `McpPool` 后台连接，被禁用的 MCP server 保持禁用。

#### Scenario: 全局禁用 MCP server 并清理冗余会话覆盖
- **WHEN** 用户对已存在会话覆盖的 MCP server 以 `GlobalDisk` 作用域执行启用或禁用
- **THEN** 变更原子写入所属配置文件、触发回声抑制避免重复重载，同时清除当前会话中 `OverrideScope::Session` 与 `OverrideScope::Memory` 对应的覆盖键并使其来源回归 `Disk`。

#### Scenario: Fork 会话继承父会话内存覆盖
- **WHEN** 父会话存在 `Session` 级别的 MCP/内置工具/Skill/Hook 覆盖并执行 `/fork`
- **THEN** 新打开的子会话通过 Solaris 日志继承 MCP/内置工具持久覆盖、并复制父会话的 Skill/Hook 覆盖状态，且子会话后续修改覆盖不影响磁盘配置。

#### Scenario: 复用当前活跃会话时保留内存覆盖并校验存活
- **WHEN** 客户端对当前已打开且 Solaris 内核仍处于存活状态的 `session_id` 调用 `load_session`（例如 `/fork` 后的界面跟进加载）
- **THEN** `RuntimeController` 直接复用当前活跃会话句柄并保留其覆盖状态，不触发关闭重开；若该会话已在 Solaris 侧关闭或失效，则清理旧句柄并从磁盘重新打开（从 Solaris 日志回填持久会话工具覆盖）。

#### Scenario: 会话级禁用内置核心工具并按分支回退
- **WHEN** 调用方通过 `set_tool_override_for` 以 `OverrideScope::Session` 禁用非保留内置核心工具（如 `bash`），并在后续安全点执行 `/rewind`
- **THEN** 禁用状态在重开与 `/fork` 后保留，且 `/rewind` 到禁用前的安全点时自动随分支回退恢复继承状态；尝试覆盖保留系统工具名时返回错误。
