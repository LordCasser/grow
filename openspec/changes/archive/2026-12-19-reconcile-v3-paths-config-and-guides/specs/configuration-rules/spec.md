## MODIFIED Requirements

### Requirement: Live hot-reload of config, MCP, skills, hooks, and agents
`RuntimeController` SHALL 持续观察用户与已信任项目的配置文件及扩展目录（`$GROW_HOME/{config.toml,AGENTS.md,skills/,agents/,hooks/,rules/}` 与 `<cwd>/.grow/{config.toml,skills/,agents/,hooks/,rules/}`、`<cwd>/AGENTS.md`）：仅对自有配置文件采用 `blake3` 内容哈希以识别同时间戳原子替换，对扩展目录树采用纯元数据指纹（路径、文件类型、大小、修改时间及 Unix `dev`/`ino`）而不读取或内容哈希任意扩展文件内容；差异通过 `AgentServer::update_surface`（含两阶段 `refresh_open_session_skills`）、`McpPool`、`RuntimeHooks` 和权限状态热生效到当前运行会话，且不破坏进行中的对话上下文或会话内存覆盖。所有 `GlobalDisk` 配置写回 SHALL 经统一进程级写锁序列化，并在目标 TOML 文件存在语法错误或不可读时拒绝覆盖。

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

### Requirement: Grow home separates user config/extensions, executables, pure session engine state, caches, and logs without engine branding
`$GROW_HOME` SHALL organize files into brand-neutral semantic tiers without legacy v2 paths or engine vendor names:
- Root user-authored files and project-symmetrical extensions: `config.toml`, `trust.toml`, `AGENTS.md`, `agents/`, `skills/`, `hooks/`, `rules/`, `logo/`.
- High-trust executables: `bin/grow`, `bin/vendor/`, and `bin/releases/` (so clearing `cache/` never dangles managed symlinks).
- Durable machine state under `state/`: pure engine session volume `state/sessions/` (`sessions_dir = ""`, containing zero Grow host or tool files), separated per-session Grow host/tool artifacts `state/session-files/<session_id>/`, managed worktrees `state/worktrees/{sessions,pool}/` and `state/worktrees.db`, `state/drafts/`, `state/last-copy.txt`, and `state/ui.json`.
- Rebuildable caches under `cache/`: `cache/completions/`, `cache/version.json`, `cache/docs/`, and fixed-name `cache/bwrap-deny-{file,dir}` placeholders.
- Unified diagnostics under `logs/`: `logs/unified.jsonl`, `logs/hooks.log`, `logs/debug/`, `logs/traces/`, `logs/memtrace/`, `logs/crash/`, and `logs/sandbox-events.jsonl`.

#### Scenario: Creating and running a session keeps the engine session directory pure
- **WHEN** a Grow v3 session is created and writes tool outputs, terminal logs, scratch files, images, or file baselines
- **THEN** `$GROW_HOME/state/sessions/<session_id>/` contains only engine-managed files (`journal.jsonl`, `artifacts/`, `index/`, `.lock`), while all Grow host and tool artifacts reside under `$GROW_HOME/state/session-files/<session_id>/`.

#### Scenario: Deleting a session removes both engine volume and host session files
- **WHEN** a quiescent session is deleted via Grow
- **THEN** the engine removes `$GROW_HOME/state/sessions/<session_id>/` under lock and Grow removes `$GROW_HOME/state/session-files/<session_id>/`, leaving no stale sidecars behind.

#### Scenario: Redundant active_sessions registry is absent
- **WHEN** Grow sessions open, close, or restart after a crash
- **THEN** Grow does not create or read `active_sessions.json` or `active_sessions.lock`, relying on the session engine's exclusive per-session lock (`409 session-already-open`) to prevent dual writers.

## ADDED Requirements

### Requirement: Canonical skill discovery, MCP doctor labels, and configuration example match Grow v3 runtime schema
Grow v3 skill discovery across runtime catalog construction, mid-session path discovery (`discover_skills_for_paths`), TUI bundle inspection, and Folder Trust repository config detection SHALL scan `skills/` subdirectories (`SKILL.md`) exclusively and ignore retired `commands/` subdirectories. `grow mcp doctor` SHALL format the user configuration source path as `~/.grow/config.toml` when `GROW_HOME` resolves to the default home directory and `$GROW_HOME/config.toml` when `GROW_HOME` points to a custom root. The repository's `config.example.toml` SHALL parse cleanly via `RuntimeConfig::from_toml` and document only active Grow v3 configuration tables (`[cli]`, `[ui]`, `[pager.*]`, `[models]`, `[provider.*]`, `[retry]`, `[recall]`, `[agent]`, `[subagents]`, `[goal]`, `[toolset]`, `[web_fetch]`, `[lsp]`, `[sandbox]`, `[permissions]`, `[mcp]`, `[mcp_servers.*]`, `[skills]`, `[hooks]`, `[dashboard]`, `[folder_trust]`).

#### Scenario: Retired commands directories are ignored across runtime and dynamic discovery
- **WHEN** `$GROW_HOME/commands/legacy.md` or `<cwd>/sub/.grow/commands/legacy.md` exists alongside `skills/<name>/SKILL.md`
- **THEN** runtime skill discovery, mid-session path discovery, bundle skill listing, and repository folder-trust detection load only `skills/` entries and ignore `commands/`.

#### Scenario: MCP doctor reflects custom GROW_HOME in user config label
- **WHEN** `GROW_HOME` resolves to a custom directory distinct from the default `~/.grow` home
- **THEN** `grow mcp doctor` labels the user configuration source as `$GROW_HOME/config.toml` instead of hardcoding `~/.grow/config.toml`.

#### Scenario: Repository config.example.toml parses cleanly as a Grow v3 RuntimeConfig
- **WHEN** `config.example.toml` is parsed by `toml::from_str` and passed to `RuntimeConfig::from_toml`
- **THEN** parsing succeeds without unknown-key or range errors in `[retry]` or `[recall]` and populates valid `[permissions]`, `[web_fetch]`, and provider model entries.
