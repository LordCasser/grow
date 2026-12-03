## ADDED Requirements

### Requirement: Live hot-reload of config, MCP, skills, hooks, and agents
`RuntimeController` SHALL 持续观察用户与已信任项目的配置文件及扩展目录（`$GROW_HOME/{config.toml,mcp.json,skills/,commands/,agents/,hooks/,rules/}` 与 `<cwd>/.grow/{config.toml,skills/,commands/,agents/,hooks/,rules/}`、`<cwd>/.mcp.json`、`AGENTS.md`）：仅对自有配置文件采用 `blake3` 内容哈希以识别同时间戳原子替换，对扩展目录树采用纯元数据指纹（路径、文件类型、大小、修改时间及 Unix `dev`/`ino`）而不读取或内容哈希任意扩展文件内容；差异通过 `AgentServer::update_surface`（含两阶段 `refresh_open_session_skills`）、`McpPool`、`RuntimeHooks` 和权限状态热生效到当前运行会话，且不破坏进行中的对话上下文或会话内存覆盖。所有 `GlobalDisk` 配置写回 SHALL 经统一进程级写锁序列化，并在目标 TOML 文件存在语法错误或不可读时拒绝覆盖。

#### Scenario: 外部编辑配置新增模型或修改权限规则
- **WHEN** 运行中外部修改 `config.toml` 新增模型或调整权限规则
- **THEN** 热重载检测内容变化后更新 Solaris providers/profiles 与内存权限状态，并广播更新事件；若配置文件正处于语法错误中间态，保留上一个有效快照且不中断当前会话。

#### Scenario: 外部修改技能文件并原子刷新已打开会话
- **WHEN** 运行中新增、编辑或删除技能目录中的 `SKILL.md`
- **THEN** 元数据轮询在不读取扩展目录文件内容的前提下检测到路径/大小/mtime/inode 变化，运行时重新物化技能目录并通过两阶段 `refresh_open_session_skills` 原子刷新当前会话技能快照与可用技能列表，同时保留任何未冲突的会话级技能覆盖。

#### Scenario: 内部落盘写回不触发回声重载风暴
- **WHEN** 运行时通过全局作用域将配置变更原子写回磁盘
- **THEN** `ConfigEchoGuard` 记录写入内容哈希并抑制对应文件的自写回声事件，避免重复解析与重连循环；若原子写入失败则回滚对应的回声记录。

#### Scenario: 配置文件存在语法错误时拒绝全局写回
- **WHEN** 目标 `config.toml` 当前包含未完成编辑导致的 TOML 语法错误，且用户在运行中触发任意 `GlobalDisk` 配置保存（MCP server/tool 开关、Skill 开关、新增/删除 server、UI 设置等）
- **THEN** 写入路径拒绝以空文档覆盖并向调用方/界面返回明确的语法错误提示，磁盘原文件保持逐字节不变，且不污染 `ConfigEchoGuard`。
