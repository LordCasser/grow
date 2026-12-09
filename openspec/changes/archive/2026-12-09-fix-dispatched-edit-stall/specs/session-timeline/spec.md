## ADDED Requirements

### Requirement: Workspace checkpoints exclude Grow machine data
当工作区等于或包含 Grow 主目录时，快照捕获、预览及文件回退 SHALL 排除该主目录下的 state、cache、logs 和 bin 目录，并保留用户配置等工作区文件的回退能力。

实现入口见 `crates/grow-runtime/src/storage.rs` 的 `ShadowGitCheckpoints`。

#### Scenario: 从 Grow 主目录编辑配置
- **WHEN** 已获批准的编辑在 Grow 主目录捕获撤回快照
- **THEN** 快照可还原 config.toml，并跳过运行数据，包括快照仓库和会话索引。

#### Scenario: 旧快照包含运行数据
- **WHEN** 预览或还原的快照曾收录 Grow 的机器目录
- **THEN** 预览和还原均跳过这些目录，保留磁盘上的当前内容。

#### Scenario: 从托管工作树编辑项目
- **WHEN** 工作区是 Grow 的 state/worktrees 下的项目
- **THEN** 该项目的文件仍可捕获及回退。
