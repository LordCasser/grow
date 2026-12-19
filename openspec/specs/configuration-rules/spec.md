# configuration-rules Specification

## Purpose
定义个人配置、项目配置和 Agent 规则的发现边界。覆盖个人配置的固定来源与解析错误、项目内配置查找，以及规则文件的去重和排序；不从发现行为推导额外的信任授权。

## Requirements

### Requirement: User config authority
个人配置 SHALL 从 GROW_HOME 下的 config.toml 加载，缺失文件按空配置处理，语法错误明确返回错误。

#### Scenario: 配置语法错误
- **WHEN** 个人 config.toml 无法解析
- **THEN** 报告 TOML 行列信息，不静默改用 cwd 的同名文件。

证据：`crates/codegen/config/src/loader.rs` — `load_from_disk`。

### Requirement: Project scoped config discovery
项目配置 SHALL 通过工作区配置发现逻辑查找仓库内 .grow/config.toml。

#### Scenario: 打开项目目录
- **WHEN** find_project_configs 运行于工作目录
- **THEN** 返回该仓库发现范围内的配置路径。具体 trust 与覆盖次序由加载方决定。

证据：`crates/codegen/workspace/src/project_config.rs` — `find_project_configs`。

### Requirement: Agent rule discovery
Agent 规则 SHALL 发现 AGENTS.md 与规则目录中的 Markdown 文件，并去重规范路径。

#### Scenario: 加载目录规则
- **WHEN** 多个发现根指向同一规范路径
- **THEN** 规则发现去重，目录内 Markdown 规则按文件名排序。

证据：`crates/codegen/agent/src/prompt/agents_md.rs` — `find_rules_files`。

### Requirement: Untrusted project LSP cannot shadow permitted sources
LSP 执行配置合并 SHALL 在项目来源参与同名覆盖之前应用项目信任许可。未获准的项目 LSP 配置 SHALL 不遮蔽用户或已允许插件的同名配置。

#### Scenario: 未信任项目同名覆盖
- **WHEN** 未信任项目与用户或已允许插件定义同名 LSP server
- **THEN** 合并保留允许来源的配置，项目命令不进入可执行服务器集合。

#### Scenario: 信任项目覆盖
- **WHEN** 已信任项目与其他来源定义同名 LSP server
- **THEN** 项目配置继续覆盖低优先级来源，其他无冲突允许来源保留。

证据入口：`tools/src/implementations/lsp/config.rs` 的 sourced loader、`workspace/src/handle.rs` 和 `shell/src/agent/mvp_agent/agent_ops.rs`（均在 `crates/codegen/`）。inspect 只展示配置并标记禁用，不授权执行。

### Requirement: Web fetch cache respects configured capacity
web_fetch 文本缓存 SHALL 遵守 max_cache_entries 最大条目数，零表示不保存缓存；更新已有 URL SHALL 不淘汰其他条目。

#### Scenario: 零容量
- **WHEN** max_cache_entries 为零且获取完成的文本尝试进入缓存
- **THEN** 不保留条目，后续缓存查询不命中。

#### Scenario: 满容量更新
- **WHEN** 缓存已满且再次写入已有 URL
- **THEN** 更新该 URL 内容与插入时间，保留其他条目。

#### Scenario: 满容量新增
- **WHEN** 缓存已满且写入新 URL
- **THEN** 淘汰最早插入的条目，插入新内容且总条目数不超过配置上限。

### Requirement: Web fetch bounds response accumulation
web_fetch SHALL 在接收解码后的响应正文时执行 max_content_length 检查，累计缓冲区不超过上限；超限 SHALL 返回 ResponseTooLarge，不等待响应结束。

#### Scenario: 持续分块响应超限
- **WHEN** 未结束的响应提供的解码正文已经超过 max_content_length
- **THEN** 立即停止累积并返回大小错误。

#### Scenario: 恰好上限
- **WHEN** 完整响应正文长度恰好等于 max_content_length
- **THEN** 正常处理正文；上限为零时允许空响应并拒绝非空响应。

### Requirement: Project config watches survive directory creation
已注册项目的配置监听 SHALL 在 .grow 晚于启动创建或被删除后重建时继续观察 config.toml；补挂 SHALL 不依赖配置内容变化或 MCP reload 去重结果，监听范围保持非递归。

#### Scenario: 首次创建项目配置目录
- **WHEN** 注册 cwd 时没有 .grow，随后创建目录和配置文件
- **THEN** 首次配置和后续写入均能触发配置事件。

#### Scenario: 删除并重建目录
- **WHEN** 已监听 .grow 被删除并重建
- **THEN** 新目录配置更新继续可观察。

#### Scenario: 项目取消注册
- **WHEN** cwd 已 unwatch 后创建或重建 .grow
- **THEN** 不为该 cwd 重新挂载监听。

A config directory notification SHALL reuse the existing directory-identity reconciliation; an unchanged directory entity SHALL NOT cause an unconditional native unwatch/watch cycle. A replacement SHALL still attach the new entity only while an applicable source owner remains.

#### Scenario: Ordinary directory notification
- **WHEN** an event names an already watched .grow directory whose filesystem identity is unchanged
- **THEN** the watcher retains that native registration and subsequent config writes remain observable without restarting the watch stream.

On macOS, config observation SHALL use non-recursive directory metadata polling and config.toml-only content comparison at the existing debounce interval so adding/removing project watches does not recreate an FSEvents stream and discard intervening configuration changes. Other watcher purposes and platforms SHALL retain their current event sources. Polling SHALL NOT recursively traverse project contents.

#### Scenario: Configuration changes while another project interest is registered
- **WHEN** macOS config observation is registering or releasing another project's watch interest while an owned config changes
- **THEN** that config's final metadata/content change remains observable without resetting its event source; the current project/global reload scope is preserved.

#### Scenario: Same-timestamp atomic config replacement
- **WHEN** an owned config.toml is replaced with different bytes but the same modification time and length
- **THEN** macOS observation detects its changed content without hashing unrelated project files.

### Requirement: Discovery watches follow replacement directories
项目 discovery watcher SHALL 在已存在的 .grow 及其 seed 目录被替换后继续接收更新；曾注册路径 SHALL 不等于当前目录已被监听。普通文件更新 SHALL 不导致无条件重建全部递归监听。

#### Scenario: 已存在的根删除后重建
- **WHEN** 启动时.grow存在，随后删除并重建.grow及workflows
- **THEN** 新workflows的后续修改仍可观察。

#### Scenario: 原子替换与普通修改
- **WHEN** 已监听 skills 或 .grow 被原子替换后执行刷新
- **THEN** 新实体得到注册；随后普通文件修改和重复刷新不重复注册。

#### Scenario: Skills watcher 根重建
- **WHEN** SkillsFileWatcher 的项目 .grow 删除后重建
- **THEN** 根目录及 skills 递归监听恢复，嵌套技能修改继续可观察。

### Requirement: Skill baseline metadata updates reach runtime
技能 baseline 重读 SHALL 将同一路径的元数据变化协调到运行时技能表；完全相同的 baseline SHALL 不因重复加载产生多余协调。

#### Scenario: 原路径停用或修改描述
- **WHEN** baseline 路径不变但 enabled 或 description 改变
- **THEN** 产生协调结果，runtime_skills 携带最新元数据。

#### Scenario: 完全相同的重读
- **WHEN** baseline 内容与顺序均未改变
- **THEN** 不产生新的 pending baseline 协调。

#### Scenario: 描述更新进入提示
- **WHEN** 可见技能在同一路径更新描述
- **THEN** baseline 协调产生的技能提示包含新描述；停用的技能不出现在新提示中。

### Requirement: Refreshed baseline supersedes same-path discoveries
新 baseline SHALL 接管其包含的规范技能路径，旧动态副本 SHALL 不遮蔽该路径的新元数据或条件门控；未包含的动态技能 SHALL 保留。

#### Scenario: 同路径动态副本被刷新
- **WHEN** 已动态发现的技能进入更新后的 baseline
- **THEN** 投影使用最新 baseline 内容，其他路径动态发现不丢失。

#### Scenario: 新增条件门控
- **WHEN** 先前无条件动态技能在新 baseline 中具有尚未触发的 paths 条件
- **THEN** 旧动态副本不使它继续可见。

### Requirement: Dynamic discovery respects known skill authority
后续动态发现 SHALL 不以未应用配置的同路径副本遮蔽已加载 baseline；已知条件技能 SHALL 保持当前门控，直到匹配激活或 baseline 更新。

#### Scenario: 重新发现停用技能
- **WHEN** 已加载 baseline 的技能停用，随后动态发现同一路径的原始启用副本
- **THEN** 保持停用状态，不为该副本产生新发现提示。

#### Scenario: 重新发现条件技能
- **WHEN** 已知未激活条件技能被再次解析且缺少当前门控字段
- **THEN** 仍保留当前门控，真实路径匹配后正常激活。

### Requirement: Skill substitutions do not reinterpret inserted values
技能模板替换 SHALL 只解释原始正文中的 token，插入的参数或上下文值 SHALL 按字面保留。显式 $ARGUMENTS[N] 缺失索引 SHALL 替换为空。

#### Scenario: 参数包含占位符文本
- **WHEN** 参数本身含有 $0 或 ${SESSION_ID} 等文本
- **THEN** 插入后不再展开这些文本。

#### Scenario: 上下文值含占位符
- **WHEN** skill_dir 等上下文值含其他 token 文本
- **THEN** 值作为原文插入，不级联展开。

#### Scenario: 显式大索引
- **WHEN** 正文引用不存在的 $ARGUMENTS[1000000]
- **THEN** 该 token 变为空，不产生部分替换残留。

### Requirement: Skill link resolution edits only destination text
技能内部链接解析 SHALL 只修改目的地址源码范围，保持标签、标题和非链接文本不变。对于非绝对路径且非 URI scheme 的技能相对链接：若原始目标路径本身存在于技能目录内，按字面文件名解析；否则若携带 `#fragment` 锚点且 `#` 之前的文件路径（必要时经严格 UTF-8 百分号解码）解析后规范位于技能目录内，解析 SHALL 将文件部分改写为技能内绝对路径并保留原始 `#fragment`。纯文内锚点（`#...`）、URI scheme 以及已是绝对路径的目标 SHALL 保持不变。当传入相对 `skill_dir` 时，解析输出 SHALL 锚定为绝对路径且不含冗余 `.` 段。

#### Scenario: 目标和标题同名
- **WHEN** 技能正文链接的目标与 title 都包含同一文件名
- **THEN** 只将目标解析为技能目录内路径，title 保持原文。

#### Scenario: 标签和代码中的同名文本
- **WHEN** 链接标签、嵌套图片或代码片段包含同名地址
- **THEN** 仅实际链接/图片的目的地址被改写，代码和标签文本保留。

#### Scenario: 特殊字符路径
- **WHEN** 目标包含 Markdown 转义括号、字符实体、空格或 `%20` 百分号编码空格
- **THEN** 新目标仍能被 Markdown parser 解析为正确的技能内绝对路径。

#### Scenario: 携带锚点片段或已绝对化的技能链接
- **WHEN** 技能正文包含指向技能目录内文件的相对链接 `[Workflow](reference/routing.md#workflow-questions)`、纯文内锚点 `[Top](#top)` 以及已展开为绝对路径的链接 `[Abs](/abs/skill/reference/routing.md#top)`
- **THEN** 相对文件链接目的地址被改写为 `<abs_skill_dir>/reference/routing.md#workflow-questions`，纯锚点与已绝对化链接均保持不变；若技能目录外路径附加 `#fragment`，仍拒绝改写。

### Requirement: Skill frontmatter uses complete delimiter lines
技能元数据解析和正文提取 SHALL 仅将去除行两侧空白后恰为 --- 的行作为分隔符，保持与流式读取一致。

#### Scenario: 前缀伪分隔符
- **WHEN** 开始或结束位置只有 ---suffix 而无完整分隔行
- **THEN** 不解析为完整 frontmatter，不丢弃正文。

#### Scenario: 换行与末尾
- **WHEN** 分隔行使用 LF、CRLF 或关闭分隔行位于 EOF
- **THEN** 元数据与正文边界正确，真正关闭行之后的正文保留。

### Requirement: Skill frontmatter reading bounds source consumption
read_frontmatter_only SHALL 在底层限定读取至 MAX_FRONTMATTER_BYTES 加一个探测字节，超限行不加入 metadata；UTF-8 在探测边界被截断 SHALL 不作为真实编码错误报告。

#### Scenario: 超长单行
- **WHEN** frontmatter 候选包含大于上限的单行
- **THEN** 读取量不超过上限加一，不保留超限行。

#### Scenario: 边界截断多字节字符
- **WHEN** 合法 UTF-8 长行在读取上限处被截断
- **THEN** 按超限结束，而非返回编码错误。

### Requirement: Loaded skill bodies preserve empty snapshots
技能正文加载成功后 SHALL 保存已加载状态，包括空正文。读取已加载正文 SHALL 返回快照，不重新读取磁盘。未加载的 synthetic path SHALL 返回缺少正文错误。

#### Scenario: Empty file body frozen before disk changes
- **WHEN** 空技能正文被加载为快照，随后文件被修改或删除
- **THEN** 读取快照仍成功返回空正文。

#### Scenario: Explicit empty synthetic body
- **WHEN** synthetic path 技能携带已加载空正文
- **THEN** 返回空正文；只有缺失正文时返回错误。

### Requirement: Agent skill preloading respects disabled entries
Agent skills 声明解析 SHALL 在名称解析后尊重选定技能的 enabled 状态。禁用条目 SHALL 不被预加载或注入提示词，且不得因禁用回退到另一个同名条目。显式声明的技能缺失、歧义、禁用或正文读取失败 SHALL 作为明确配置错误使 Agent 构建失败，不得仅写日志后继续构建一个缺少声明依赖的 Agent。

#### Scenario: Disabled skill explicitly named
- **WHEN** agent 声明匹配禁用的 native 技能或 qualified plugin 技能
- **THEN** 该技能不进入预加载结果或提示词，构建返回明确的无法加载错误。

#### Scenario: Disabled entry precedes enabled name collision
- **WHEN** 已解析名称选中禁用技能，后续目录还有同名启用技能
- **THEN** 构建明确失败，不加载后续同名技能；独立构建中单独声明的启用技能仍正常加载。

#### Scenario: Missing or unreadable declared skill
- **WHEN** agent skills 声明的名称无法唯一解析或正文读取失败
- **THEN** 构建返回指明技能名称与原因的错误，不把未满足的依赖静默省略。

### Requirement: Skill toggles use exact catalog identity
技能开关和 disabled 配置 SHALL 使用目录去重身份：原生技能为 name，插件技能为 plugin:name。一次开关 SHALL 只改变指定身份条目，不影响其他同名身份。

#### Scenario: Plugin skill shares native name
- **WHEN** 禁用 plugin:name，且同时存在原生 name
- **THEN** 插件技能禁用，原生技能保持启用。

#### Scenario: Native skill shares plugin name
- **WHEN** 禁用原生 name，且同时存在插件的同名技能
- **THEN** 仅原生技能禁用，插件技能保持启用；列表开关发送所选条目的目录身份。

### Requirement: Skill ignore paths cover plugin candidates
技能发现 SHALL 对插件候选应用与原生来源相同的 ignore 路径过滤，且在合并去重前执行。忽略指定路径 SHALL 不影响其他路径下的同名技能。

#### Scenario: Ignored plugin directory
- **WHEN** ignore 指向插件技能目录
- **THEN** 该目录下技能不进入发现结果，其他路径的原生同名技能仍保留。

#### Scenario: Ignored plugin skill file
- **WHEN** ignore 仅指向某个插件 SKILL.md
- **THEN** 该文件条目排除，未忽略的插件 sibling 继续可见。

### Requirement: Config writes stop on existing-file read errors
配置保存 SHALL 仅在目标不存在时使用空配置；其他读取失败 SHALL 返回错误且不得替换原文件。读改写操作 SHALL 在初始加载失败时停止，不执行修改闭包。

#### Scenario: Existing config is invalid UTF-8
- **WHEN** 设置保存无法将已有文件读取为 UTF-8
- **THEN** 返回错误，原文件字节保持不变。

#### Scenario: Config does not exist
- **WHEN** 设置保存目标文件不存在
- **THEN** 正常创建有效 TOML 配置。

### Requirement: Settings updates edit raw config values
设置读改写 SHALL 从原始 TOML 构造编辑值，不应用环境展开或运行时版本覆盖。未修改的环境变量引用 SHALL 保持字面形式；运行时加载仍按原规则解析。

#### Scenario: Unrelated setting update with environment reference
- **WHEN** skills.paths 包含环境变量引用，读改写仅修改 disabled
- **THEN** paths 仍保留原始引用，disabled 更新正常保存。

### Requirement: Settings updates reject invalid writable sections
设置读改写 SHALL 严格解析其写回的配置段；存在但类型错误的段 SHALL 导致错误并保留原文件，不执行修改闭包。缺失段可以使用默认值，未知字段继续按现有合并保留。

#### Scenario: Valid TOML with invalid skill field type
- **WHEN** skills.paths 为整数，用户修改其他设置
- **THEN** 返回 skills 段类型错误，原文件不变。

#### Scenario: Unknown field in otherwise valid section
- **WHEN** 合法配置段包含未知字段并修改一个已知字段
- **THEN** 已知字段更新且未知字段保留。

### Requirement: Empty known skill settings retain unknown fields
技能配置的已知字段全部清空时，保存 SHALL 仅移除已知字段并保留未知字段；仅在没有任何字段剩余时删除 skills 段。

#### Scenario: Unknown-only skill section during unrelated update
- **WHEN** skills 仅包含未知字段，用户修改其他设置
- **THEN** 未知字段保留。

#### Scenario: Last known skill field cleared
- **WHEN** 最后一个已知技能字段被清空
- **THEN** 未知子表保留；没有未知字段时 skills 段删除。

### Requirement: Config temporary files preserve privacy and clean up
配置原子写入 SHALL 使用同目录独占临时文件，失败时清理未提交文件。Unix 新配置 SHALL 默认仅所有者读写；已有目标权限 SHALL 在写内容前应用，权限读取或设置失败 SHALL 返回错误。

#### Scenario: New Unix config
- **WHEN** 创建新的配置文件
- **THEN** 文件权限为 0600 或更严格。

#### Scenario: Existing private config update
- **WHEN** 覆盖已有 0600 配置
- **THEN** 临时文件及最终文件不扩大权限。

#### Scenario: Replacement fails
- **WHEN** 临时文件不能替换目标
- **THEN** 返回错误，目标不变且临时文件被清理。

### Requirement: Settings updates persist explicit field clearing
设置读改写 SHALL 删除修改前存在、修改后明确清空并不再序列化的已知字段，包括嵌套字段。未修改和未知字段 SHALL 保留。

#### Scenario: Restore optional setting defaults
- **WHEN** 取消子任务策略、屏幕模式或默认模型被设为 None
- **THEN** 对应旧配置键删除，重新读取使用默认值。

#### Scenario: Nested clearing with unknown siblings
- **WHEN** 一个已知嵌套字段被清空，同表还有未知字段
- **THEN** 仅已知字段删除，未知字段保留。

### Requirement: Skill configuration path component boundaries
技能添加清理 ignore 与技能路径计数 SHALL 使用路径组件包含关系，不能将仅共享字符串前缀的相邻路径视为祖先或后代。

#### Scenario: Add beside ignored directory
- **WHEN** 添加 foo，ignore 包含 foobar 和 foo 的祖先、后代或自身
- **THEN** 保留 foobar，仅移除与 foo 真正重叠的 ignore，重复添加不重复记录路径。

#### Scenario: Count source skills
- **WHEN** 统计 foo 下的技能，同时存在 foobar 下的技能
- **THEN** 只统计 foo 本身或其后代，添加响应复用相同语义。

### Requirement: Skill management compares resolved path aliases
技能管理 SHALL 在添加去重、取消 ignore、移除和来源计数时比较解析后的文件系统路径。比较不得重写保留条目的配置原文。配置相对路径沿用发现器的进程工作目录基准，请求相对路径使用请求工作目录。目标不存在时，保存或比较的是当次锚定路径表达式；后续请求按当前文件系统重新解析，不从已删除符号链接推断历史目标。移除无匹配项 SHALL 明确报告未匹配，不声称已经移除。

#### Scenario: Add already configured symlink target
- **WHEN** 配置 paths 和 ignore 使用指向现有技能目录的符号链接，用户添加其真实路径
- **THEN** 清除对应 ignore，不新增重复路径，已有 paths 写法保留。

#### Scenario: Remove or count a symlink source
- **WHEN** 配置使用现有符号链接，用户按真实路径移除，或统计该来源
- **THEN** 移除对应配置项，来源计数包含真实路径下的技能且不包含相邻目录。

#### Scenario: Symlink removed after a canonical path was saved
- **WHEN** 添加时别名解析为现有目标并保存规范路径，随后符号链接被删除，用户按旧别名请求移除
- **THEN** 不凭旧别名删除无法证明的目标，响应明确报告未匹配；按保存的规范路径移除时仍能删除该项。

### Requirement: Raw skill config comparisons expand environment references
技能管理 SHALL 在比较原始配置路径时应用运行时配置的环境变量展开规则，再解析路径；不得将该展开写回保留条目，也不得对普通请求路径额外展开。

#### Scenario: Manage environment based configured path
- **WHEN** paths 与 ignore 使用环境变量引用一个现有目录，用户添加该真实目录
- **THEN** 清除对应 ignore、不重复添加、保留原 paths 引用；按真实路径移除时删除对应项。

#### Scenario: Literal request path
- **WHEN** 普通请求的路径文本包含 ${HOME}
- **THEN** 路径解析保留该字面文本，不将配置展开规则应用到请求。

### Requirement: Missing skill paths are anchored before canonicalization
在进程工作目录可读取时，技能路径解析 SHALL 先将相对请求 cwd 与路径锚定为绝对路径，不以目标是否存在为条件。缺失目标的 `..` 组件 SHALL 保留，不能词法折叠跨过将来可能出现的符号链接。技能 add/remove 的请求 cwd 若不能规范化为可读取目录，SHALL 在配置更新前失败，而不保存相对或猜测路径。

#### Scenario: Missing target with default cwd
- **WHEN** 目标不存在，技能请求使用默认点 cwd 和相对路径
- **THEN** 返回锚定到当前进程目录的绝对路径，添加保存该路径。

#### Scenario: Missing target with relative cwd
- **WHEN** 目标不存在，请求 cwd 本身为现有的相对目录
- **THEN** 将 cwd 与目标一起锚定到当前进程目录，不返回相对配置路径。

#### Scenario: Missing target contains parent traversal
- **WHEN** 缺失路径的中间组件后带有 `..`
- **THEN** 目标仍缺失时，锚定表达式保留该组件，不把它词法折叠成另一个路径；目标实际存在后才按真实文件系统解析。

#### Scenario: Request cwd cannot be read
- **WHEN** 技能 add/remove 的 cwd 不存在、不是目录或无法读取
- **THEN** 返回参数错误，不更新配置，也不把相对路径保存到配置中。

### Requirement: Skill reset and config reject invalid parameters
技能 reset 与 config 接口 SHALL 在执行配置读写或发现之前校验可选 cwd 参数，类型错误 SHALL 返回 invalid_params，不回退为有效默认请求。

#### Scenario: Invalid reset parameters
- **WHEN** reset 或 config 收到 null、数组或非字符串且非 null 的 cwd
- **THEN** 返回 invalid_params，不执行配置清空或技能发现。

#### Scenario: Default cwd request
- **WHEN** 请求为空对象或 cwd:null
- **THEN** 保持有效默认 cwd 请求，字符串 cwd 也正常接受。

### Requirement: Skill extension reload has a bounded execution boundary
技能扩展重载 SHALL 将同步扫描与异步请求执行隔离，限制仍未退出的扫描数量，且截止时间包含等待执行资格的时间。请求超时不得被表述为阻塞文件调用已中断。

#### Scenario: Scan remains blocked after timeout
- **WHEN** 一次扫描未退出但调用者已超时，随后又有重载请求
- **THEN** 旧扫描继续占用执行资格，后续请求不得无限创建扫描任务，仍可按截止时间失败。

### Requirement: Skill reload failure is distinct from empty discovery
技能扩展 SHALL 将重载超时或 worker 失败返回为错误，不转换为成功空列表；已完成的配置保存 SHALL 不被宣称回滚。

#### Scenario: Reload fails after settings save
- **WHEN** 添加、移除或 reset 已完成保存，后续重载失败
- **THEN** 返回明确的重载失败，保留已保存配置，不返回空成功技能目录。

#### Scenario: Empty discovery succeeds
- **WHEN** 扫描正常完成且未找到技能
- **THEN** 返回正常的空技能列表。

### Requirement: Config skill scope uses resolved source identity
配置技能 SHALL 根据配置根与仓库根的规范路径包含关系分类 Repo/User，不能因符号链接写法改变同一根的分类；扫描输入原文 SHALL 保持不变。

#### Scenario: External alias points into repository
- **WHEN** 配置路径在仓库外，但链接到仓库内现存技能根
- **THEN** 该配置来源分类为 Repo。

#### Scenario: Repository alias points outside
- **WHEN** 配置路径文本在仓库内，但链接到仓库外技能根
- **THEN** 该配置来源分类为 User。

### Requirement: Automatic skill discovery respects repository boundary through cwd aliases
自动技能发现 SHALL 在 cwd 和 Git root 的规范路径上执行祖先遍历与停止判断，符号链接 cwd 不得导致越过仓库边界或漏掉仓库内来源。

#### Scenario: Cwd alias outside repository
- **WHEN** cwd 是仓库外指向仓库子目录的链接，链接父目录也有 .grow
- **THEN** 发现实际子目录至仓库根的 .grow，不从链接的外部祖先发现项目技能。

#### Scenario: Local grow directory is a link
- **WHEN** 实际 cwd 的 .grow 链接到共享目录
- **THEN** 仍按本地入口赋予 Local scope，不因目标位置改成 User。

### Requirement: Skill walks do not revisit ancestor directories
技能递归扫描 SHALL 在加入技能文件及递归之前拒绝指向当前祖先目录的链接，使用规范目录身份；不同非祖先别名入口 SHALL 保留既有词典序与发现行为。

#### Scenario: Child links back to scan root
- **WHEN** 子目录链接回已有 SKILL.md 的扫描根
- **THEN** 不经链接再次加入根技能或重复递归，正常子技能仍发现。

#### Scenario: Independent aliases share a target
- **WHEN** 两个非祖先链接指向同一技能目录
- **THEN** 两入口仍按词典序发现，后续身份去重负责消除重复文件。

### Requirement: Injected skill directories include their root skill
Server/Bundled 注入目录 SHALL 使用根 SKILL.md 加递归子目录的统一发现语义，保留对应来源 scope 和规范文件去重。

#### Scenario: Injected directory is itself a skill
- **WHEN** 注入目录根及子目录均有有效 SKILL.md
- **THEN** 二者均被发现并保持 Server 或 Bundled scope。

#### Scenario: Injected path repeated
- **WHEN** 同一注入目录重复配置
- **THEN** 根技能与子技能各保留一次。

### Requirement: Skill description previews bound underlying reads
描述回退 SHALL 在底层读取时限制为 frontmatter 预算加正文预览预算，允许额外一个探测字节；不得为生成短描述完整读取任意长度正文。显式技能正文加载不受此预览上限影响。

#### Scenario: Large body needs fallback description
- **WHEN** 技能需要回退描述且文件超过预览预算
- **THEN** 只读取预算及一个探测字节，在预览内生成描述。

#### Scenario: UTF-8 crosses preview boundary
- **WHEN** 截断边界落在多字节字符内部
- **THEN** 丢弃末尾不完整字符；预览内部非法 UTF-8 仍报读取错误并回退技能名。

### Requirement: Oversized skill frontmatter is not downgraded to plain content
技能发现 SHALL 拒绝已识别 opening fence 后超过 frontmatter 读取预算的文件，不得将截断的元数据当成无 frontmatter 普通技能。

#### Scenario: Restrictions occur after oversized metadata
- **WHEN** 已开始的 frontmatter 超限，限制字段位于未读部分
- **THEN** 读取返回错误，发现跳过技能，不以默认限制值加载。

#### Scenario: Long plain body has no frontmatter
- **WHEN** 长正文没有 opening fence
- **THEN** 保持普通技能发现及有界描述预览。

### Requirement: Malformed skill metadata is not replaced with defaults
技能发现 SHALL 跳过已开始但未闭合的 frontmatter 以及 YAML 语法错误，不得用默认元数据替换损坏的声明。

#### Scenario: Incomplete or invalid header
- **WHEN** frontmatter 有 opening fence 但未闭合，或闭合内容存在 YAML 语法错误
- **THEN** 发现跳过该文件，不生成默认无限制技能。

#### Scenario: Plain Markdown skill
- **WHEN** 内容没有 frontmatter opening fence
- **THEN** 继续允许按目录名和正文描述回退发现。

### Requirement: Skill paths reject invalid field types
技能 paths 限制 SHALL 接受字符串或纯字符串列表，错误类型及混合列表 SHALL 返回解析错误，不得静默丢弃并产生无条件技能。

#### Scenario: Invalid paths type
- **WHEN** paths 为数字、布尔、映射或含非字符串的列表
- **THEN** 发现跳过技能，不将该字段视为缺省或部分有效。

#### Scenario: Valid optional paths
- **WHEN** paths 为合法字符串/字符串列表，或 null、空值、匹配全部
- **THEN** 保留既有分隔、归一化及无条件语义。

### Requirement: Skill invocation switches reject invalid boolean values
user-invocable 和 disable-model-invocation SHALL 接受 YAML 布尔及 true/false 字符串，其他显式值 SHALL 触发解析错误，不得默认为 false。

#### Scenario: Invalid invocation switch
- **WHEN** 任一调用开关为 yes、数字、null、列表或映射
- **THEN** 发现跳过该技能，不按默认调用能力加载。

#### Scenario: Valid switches and defaults
- **WHEN** 开关为合法布尔/字符串或未声明
- **THEN** 保留显式值，缺省 user-invocable 为 true、disable-model-invocation 为 false。

### Requirement: Expanded skill reference index reflects loaded blocks
技能引用结果 SHALL 按输入引用顺序分别记录加载结果，成功索引 SHALL 只包含正文与上下文贡献已经确认提交的项。运行时正文 SHALL 作为独立加载结果交付，不再拼接为用户消息中的展开信封。任何索引去重 SHALL 不合并不同调用的结果或参数。

#### Scenario: Mixed successful and failed expansions
- **WHEN** 多技能请求中有可加载技能、缺失文件或消失的目录条目
- **THEN** 按序准备，在首个失败处停止派发；整组未发布，成功索引为空，逐项诊断区分准备后取消、失败与未执行，整条输入不执行。

#### Scenario: All expansions fail
- **WHEN** 所有技能均未成功提交正文结果
- **THEN** 返回明确的失败结果，不生成空成功信封，不将该输入交给模型执行。

证据入口：`crates/codegen/shell/src/session/slash_commands.rs` 的 SkillExpansion、expand_skill_refs_shared 和 `prompt_parser.rs` 的 assemble_parts_with_skills；本条取代现有全失败返回 None 的静默继续语义。

### Requirement: Plugin skill usage reports expansion outcome
Turn admission 的插件技能使用诊断 SHALL 按实际加载提交结果设置 PluginUsed.success，不得在读取或上下文确认前宣称成功。结果不明时 SHALL 不伪造确定的成功或失败。

#### Scenario: Plugin skill expansion fails
- **WHEN** 请求的插件技能正文读取失败或目录条目已消失
- **THEN** 对应 PluginUsed.success 为 false。

#### Scenario: Mixed plugin expansion results
- **WHEN** 同一用户输入部分插件技能准备完成，另一项失败使整组未发布
- **THEN** 已实际派发的引用均不报告加载成功，诊断保留准备、失败或取消原因；未派发项不伪造使用事件。只有整组提交成功才分别报告成功。

#### Scenario: Skill interjection
- **WHEN** 技能通过 interjection 加载到运行中的 turn
- **THEN** 保留派发和加载结果诊断，不新增代表 turn 归属的 PluginUsed 事件。

#### Scenario: Commit acknowledgement is unknown
- **WHEN** 内容准备完成但持久化提交结果无法确认
- **THEN** 等待权威事实对账，不提前发布 PluginUsed.success 的确定结果。

证据入口：`crates/codegen/shell/src/session/actor/turn/admission.rs` 的 PluginUsed 与 `actor/interjection.rs` 的派发诊断。

### Requirement: Skill expansion preserves selected source identity
统一技能加载 SHALL 同时匹配解析时选定的路径、限定名称与插件身份，不得仅凭同一路径或同名使用其他来源条目。来源消失或身份无法唯一确认 SHALL 明确失败。

#### Scenario: Native and plugin skills share a path
- **WHEN** 原生技能和插件技能路径相同，调用方选定插件技能
- **THEN** 加载使用该插件条目的正文快照和插件变量。

#### Scenario: Selected source disappears
- **WHEN** 选定插件条目消失但目录仍有同路径原生技能
- **THEN** 该引用加载失败，不回退到原生条目。

#### Scenario: Ambiguous callable name
- **WHEN** 请求名称不能唯一解析为具有调用资格的条目
- **THEN** 明确报告无法解析，不任选同名技能；能够唯一解析的限定名仍可调用。

证据入口：`crates/codegen/shell/src/session/slash_commands.rs` 的 ParsedSkillRef、EffectiveCommandCatalog 与精确来源匹配。

### Requirement: Skill envelope attributes escape special characters
技能独立正文结果中的 name/args、可选引用索引的 name/path 及预加载消息的 name/description/path SHALL 在使用 XML 属性表示时转义特殊字符，正文内容 SHALL 保持原样。结构化表示 SHALL 保留原值，不把属性值解释为额外指令或字段。

#### Scenario: Quoted skill arguments and paths
- **WHEN** 名称、参数或路径包含双引号、尖括号或 &
- **THEN** 对应 XML 属性输出实体转义，字符不得形成额外属性或标签；结构化字段可还原原值。

#### Scenario: Body and duplicate references
- **WHEN** 正文包含 Markdown/标记且引用重复
- **THEN** 正文保持原样，可选展示索引仍按原始名称与路径去重，实际调用及独立结果按引用身份保留，不吞掉不同参数的加载。

证据入口：`crates/codegen/shell/src/session/slash_commands.rs` 的正文块格式化与 `crates/codegen/tools/src/implementations/skills/skill.rs` 的 build_skill_message。替换、链接、空快照、1 MiB 文件上限等未修改契约继续适用。

### Requirement: Managed syntax validator exit cleanup
托管配置语法检查器 SHALL 在观察到直接子进程退出后清理其已持有进程组，再报告验证结果；清理 SHALL 使用有界等待。

#### Scenario: Successful validator leaves descendants
- **WHEN** 检查器以零状态退出且同组后代仍运行
- **THEN** 终止同组后代，再返回成功；清理失败则返回验证错误。

#### Scenario: Failed validator leaves descendants
- **WHEN** 检查器以非零状态退出
- **THEN** 执行相同清理，保留退出错误并附加清理失败信息。

### Requirement: Managed config rollback preserves observed conflicts
托管配置事务 SHALL 在回滚前核对已发布文件身份、字节和权限；观察到变化或符号链接替换时 SHALL 保留当前目标、保留已有原始备份并报告实际备份路径，不继续覆盖或删除目标。该检查 SHALL NOT 被描述为对非协作写入者的原子 CAS。

#### Scenario: Existing target changes after publication
- **WHEN** 发布失败后的恢复发现目标已被外部编辑、替换或删除
- **THEN** 返回恢复错误，保留现状及实际原始备份，不覆盖外部内容。

#### Scenario: New target changes after publication
- **WHEN** 本次创建的目标在回滚前发生可观察变化
- **THEN** 返回恢复错误并保留现状，不删除新内容。

#### Scenario: Published target remains unchanged
- **WHEN** 发布后发生错误且目标仍为本事务发布的身份、内容和权限
- **THEN** 按既有规则恢复原内容或移除本次新建文件。

### Requirement: Managed config reads obey byte budgets
托管配置源读取 SHALL 以实际读取量执行4 MiB上限；发布与回滚前验证 SHALL 以计划输出字节长度为上限，回滚后验证 SHALL 以原始内容长度为上限。允许读取一个额外字节以检测超限，超限 SHALL 返回错误而非接受截断内容。

#### Scenario: Source grows beyond metadata size
- **WHEN** 元数据检查后读取到超过4 MiB的源内容
- **THEN** 在最多读取4 MiB加1字节后拒绝，不继续收集。

#### Scenario: Published file grows beyond planned length
- **WHEN** 验证读取的内容超过计划长度
- **THEN** 有界拒绝，并遵循既有冲突恢复契约保留外部内容。

#### Scenario: Exact budget
- **WHEN** 内容长度恰好等于读取预算
- **THEN** 返回完整内容，继续已有内容与权限检查。

### Requirement: Managed source fields share a file handle
托管配置源状态的内容、身份与权限 SHALL 来自同一个已打开文件对象，不将路径预检元数据与另一个文件的内容合并。

#### Scenario: Path replaced after opening
- **WHEN** 源文件打开后其路径被另一个文件替换
- **THEN** 已打开源的读取仍使用该句柄的内容、权限和身份，后续路径读取使用新的对象；不混合两者。

#### Scenario: Opened object validation
- **WHEN** 已打开对象不是普通文件或长度超过上限
- **THEN** 在收集内容前拒绝，实际读取仍受既有字节预算限制。

### Requirement: Managed plans preserve source readability
托管配置规划 SHALL 拒绝最终内容超过4 MiB的计划及正文或注释前缀含NUL的请求，不写出已知违反源读取规则的文件。

#### Scenario: Adding a block exceeds the source limit
- **WHEN** 渲染后的完整输出超过4 MiB，包括原文与标记
- **THEN** 规划返回明确超限错误，原文件与缺失状态保持，不生成事务文件。

#### Scenario: Exact output limit
- **WHEN** 输出恰好4 MiB且其他验证通过
- **THEN** 允许应用，后续可正常读取和幂等规划。

#### Scenario: NUL in requested body
- **WHEN** 任一请求条目正文包含NUL
- **THEN** 在规划写入前返回无效请求错误，保持源不变。

#### Scenario: NUL in comment prefix
- **WHEN** 构造的注释前缀包含NUL
- **THEN** 返回无效请求错误，不允许该前缀进入渲染。

### Requirement: Atomic state writers preserve unowned temporary paths
The shared atomic state writer SHALL leave a preexisting temporary path untouched when exclusive creation fails. Cleanup after write or publication failure SHALL apply only after this attempt has successfully created its temporary file. Successful replacement SHALL preserve the requested Unix creation-mode behavior.

#### Scenario: Temporary name collision
- **WHEN** exclusive creation fails because the temporary path already exists
- **THEN** both that path and the existing destination remain unchanged

#### Scenario: Publication fails after creation
- **WHEN** this attempt creates a temporary file but cannot publish it
- **THEN** its temporary file is cleaned up while the destination remains intact

### Requirement: Credential helper failures do not echo output payloads
Credential helper failures SHALL NOT include raw stdout or stderr content in returned or logged failure messages. Diagnostics SHALL preserve structural failure information without credential values. Pipe draining and output limits SHALL remain in force.

#### Scenario: Helper stderr contains a credential
- **WHEN** a helper exits unsuccessfully after writing credential-bearing stderr
- **THEN** the failure reports exit status and output size without echoing stderr.

#### Scenario: Malformed JSON contains sensitive values
- **WHEN** token JSON cannot be decoded because a field contains an invalid value
- **THEN** the failure reports JSON category and location without embedding that value.

### Requirement: Relative credential helper cwd resolves once
A configured relative credential-helper cwd SHALL resolve against the Grow process working directory before program resolution and child startup. The resolved directory SHALL be used consistently for relative executable paths and the child working directory.

#### Scenario: Relative executable under relative cwd
- **WHEN** a direct-exec helper specifies a relative cwd and a command such as ./token.sh
- **THEN** it starts the program inside that directory without applying the cwd prefix twice, and relative file reads use that directory.

### Requirement: Valid short-lived helper tokens remain sendable
The credential helper refresh margin SHALL trigger proactive refresh without itself making an otherwise valid token unavailable to the request-time bearer resolver. Actual expiry, token-shaping configuration changes, and a failed attempted refresh SHALL make the cached token unavailable for sending.

#### Scenario: Newly minted token inside refresh margin
- **WHEN** a helper returns a token with 30 seconds remaining
- **THEN** the request-time resolver returns that token until actual expiry or invalidation.

#### Scenario: Proactive refresh fails
- **WHEN** refreshing a near-expiry cached token fails
- **THEN** the prior token is unavailable for sending even if its original expiry is still in the future.

### Requirement: Retired inert configuration surfaces are not exposed
Shell SHALL NOT expose the empty unstable Cargo feature or the unconsumed ZDR-access setting/resolver. Removing these inert surfaces SHALL NOT introduce a new access policy.

#### Scenario: Shell feature and setting inventory
- **WHEN** inspecting supported Shell build features and remote setting types
- **THEN** the empty unstable feature and unused zdr_access_enabled field are absent.

### Requirement: Builtin publication syncs a readable directory
On Unix, builtin extraction SHALL synchronize renamed managed files through a readable descriptor opened relative to the existing pinned directory capability. The generation marker SHALL remain the last published file and failures SHALL remain observable to the transaction caller.

#### Scenario: First extraction on Linux
- **WHEN** a fresh Grow home receives one builtin extraction transaction on Linux
- **THEN** all managed files and the matching version marker are published successfully without requiring repeated startup attempts to advance the generation.

#### Scenario: Managed parent is invalid
- **WHEN** a managed parent is a file or a symlink
- **THEN** extraction fails without publishing a successful generation marker or writing through the symlink.

### Requirement: File-backed skill body reads are bounded
显式读取文件中的技能正文 SHALL 最多消费 1 MiB 加一个探测字节；源文件超过 1 MiB 时 SHALL 返回明确的超限错误，不得返回、注入或冻结截断正文。该约束适用于普通正文加载和工作流正文快照。`load_skill_content` 已携带的内存正文快照继续按现有规则返回；工作流快照创建继续读取当前文件。

#### Scenario: File-backed body is exactly at the limit
- **WHEN** 显式加载的技能文件总大小恰为 1 MiB
- **THEN** 加载完整正文，不因探测边界拒绝该文件。

#### Scenario: File-backed body exceeds the limit
- **WHEN** 普通技能正文加载或工作流正文冻结读取到超过 1 MiB 的技能文件
- **THEN** 返回包含文件路径和大小上限的错误，不提供部分正文。

#### Scenario: Preloaded body snapshot is already available during content loading
- **WHEN** `load_skill_content` 收到携带已加载正文快照的技能条目
- **THEN** 返回原快照，不重新读取或应用文件大小上限。

证据：`crates/codegen/tools/src/implementations/skills/skill.rs` — `load_skill_content`、`load_skill_with_body`；调用方为 `crates/codegen/shell/src/session/slash_commands.rs`、`crates/codegen/agent/src/prompt/skills.rs` 与 `crates/codegen/shell/src/session/workflow/tracker.rs`。

### Requirement: Skill descriptive frontmatter preserves declared string types
技能 `name`、`description`、`when-to-use`（及其 `when_to_use` 别名）、`license`、`compatibility` 和 `argument-hint` SHALL 仅把 YAML 字符串作为文本。非字符串 `name` SHALL 使用既有目录名回退；非字符串 `description` SHALL 使用既有正文描述回退；其他可选字段 SHALL 视为未提供。数值或布尔 SHALL NOT 被字符串化为技能身份、模型选择文本或展示文本。

#### Scenario: Wrong scalar type does not become skill identity
- **WHEN** `name` 为 YAML 布尔或数字，且存在有效目录名
- **THEN** 技能使用目录名，而不是字符串化后的布尔或数字。

#### Scenario: Wrong scalar type does not become selection text
- **WHEN** `description` 或 `when-to-use` 为 YAML 布尔或数字
- **THEN** description 使用现有正文回退且不标记为用户声明；when-to-use 为空，不作为模型选择短语或插件可见性条件。

#### Scenario: Optional display scalars require strings
- **WHEN** `license`、`compatibility` 或 `argument-hint` 为非字符串 YAML 标量
- **THEN** 对应字段未提供，其他合法技能元数据继续解析。

### Requirement: Skill allowed-tools declarations are displayed atomically
技能 `allowed-tools` SHALL 接受现有的分隔字符串或纯字符串列表。错误顶层类型或含非字符串元素的列表 SHALL 使整个展示字段缺省，不得静默显示部分列表；该字段 SHALL 继续只作为元数据，不改变工具授权。

#### Scenario: Mixed allowed-tools list
- **WHEN** `allowed-tools` 列表至少包含一个非字符串元素
- **THEN** 不展示部分工具声明，技能其他元数据仍正常解析。

#### Scenario: Valid allowed-tools forms
- **WHEN** `allowed-tools` 是现有分隔字符串或全字符串列表
- **THEN** 保持既有拆分结果与展示值。

### Requirement: Skill source aliases cannot increase precedence
自动与显式配置根发现的技能 SHALL 保留根来源边界：规范目标仍在规范配置根内的文件继承根 scope；递归链接目标离开该根时，按规范目标位置分类并选择根 scope 与目标 scope 中优先级较低者（Local < Repo < User），未知位置按 User。User `.grow` 根与 home 的路径别名 SHALL 按规范身份识别；显式选择的 `.grow` 根别名仍保留其入口 scope。发现路径原文 SHALL 保持用于来源展示与加载。

#### Scenario: Repo link reaches User root through a Local alias
- **WHEN** cwd `.grow` aliases the User root and a Repo config root has a descendant link to a skill in that User root
- **THEN** the linked skill remains User scope and is not promoted to Repo

#### Scenario: Home root uses an alias spelling
- **WHEN** User `.grow` is reached through a home-directory alias whose canonical root is the same
- **THEN** the source remains User even if the alias spelling is lexically inside a repository

#### Scenario: Repository root links to an external skill
- **WHEN** a skill below a Repo config root is reached through a descendant symlink whose canonical target is outside known project roots
- **THEN** the skill is classified as User rather than Repo

#### Scenario: User root links into a repository
- **WHEN** a skill below a User config root is reached through a descendant symlink into a repository
- **THEN** the skill remains User and is not promoted to Repo

#### Scenario: Explicit Local root alias retains entry scope
- **WHEN** cwd `.grow` itself is a symlink to a shared root and a skill target remains inside that resolved root
- **THEN** the skill remains Local

#### Scenario: Descendant link from aliased Local root leaves its root
- **WHEN** a skill below an explicitly selected Local `.grow` root alias is reached through a child symlink outside the resolved root
- **THEN** the skill is classified by its canonical target, capped at Local precedence, and cannot retain Local scope for an external User target

### Requirement: Skill configuration source summary uses the bounded discovery worker

`grow/skills/config` SHALL compute its automatic source summary off the asynchronous request thread under a bounded worker permit and deadline. Timeout or worker failure SHALL fail the request rather than return a partial successful summary; a timed-out worker SHALL retain its permit until it exits.

#### Scenario: Source filesystem scan blocks
- **WHEN** the source summary's filesystem scan remains blocked beyond its deadline
- **THEN** the request returns an error while the worker retains the shared discovery permit, and later requests cannot create unlimited replacement scans.

#### Scenario: Source scan completes
- **WHEN** the source summary scan finishes within the deadline
- **THEN** the response includes the existing source counts and full skill list.

### Requirement: Explicit skill preparation bounds expanded bodies
显式加载 SHALL 将替换及参数附加后的正文限制在 1 MiB UTF-8 字节，同一用户输入的多个正文 SHALL 共享该准备额度。长度算术溢出或超限 SHALL 在大分配前失败，准备过程 SHALL 以有界工作片段响应取消。该限制 SHALL 不改写已加载快照的读取语义，不替代完整请求预算，也不改变初始化预加载策略。

#### Scenario: Repeated placeholders amplify arguments
- **WHEN** 合法小模板重复引用大参数，最终正文将超过准备额度
- **THEN** 在构造完整大对象前明确失败，不产生部分 Loaded；单次替换和字面插入规则保持。

#### Scenario: Aggregate preparation reaches its limit
- **WHEN** 多技能正文各自未超限，但同输入合计超过 1 MiB
- **THEN** 超限项失败且整组不发布；恰好额度的正文可通过准备，仍须接受请求预算检查。

#### Scenario: Cancellation during expansion
- **WHEN** 用户在模板长度检查或输出构造期间取消
- **THEN** 在下一个有界工作片段结算取消，不等待全部展开、不发布部分正文。

证据入口：`crates/codegen/tools/src/implementations/skills/skill.rs` 的 read_skill_body_file 与 apply_substitutions；当前 replace_all 无准备输出上限，本条要求在保持模板语义的前提下补齐该边界。

### Requirement: Configuration watch delivery retains a live source owner
Configuration watcher callbacks SHALL check source ownership when handling a debounced path. A project config path whose last project owner has unregistered SHALL NOT publish a new change or reattach its directory watch. Global and explicitly configured source directories SHALL retain their independent watches when project registrations are released. Changes already delivered to the receiver queue need not be retracted.

#### Scenario: Project event arrives from the debouncer after unwatch
- **WHEN** a queued project .grow or config.toml path is handled after its final project registration has been released
- **THEN** the callback drops it without publishing a project change or reviving the directory watch.

#### Scenario: Global or explicit config shares a project directory
- **WHEN** a project registration is released while its directory is also watched by a global or explicit configuration source
- **THEN** the independent source watch remains and subsequent configuration writes still produce their normal events.

#### Scenario: Another cwd still owns a shared ancestor
- **WHEN** one cwd unregisters while another registration retains the same repository ancestor
- **THEN** ancestor configuration writes remain observable for the remaining owner.

### Requirement: Dynamic project watches follow resident session ownership
Existing production session-registration paths SHALL hold one dynamic configuration-watch registration per resident session in the manager registry. The registration SHALL survive actor rebuild and release on resident removal, idle-unload or agent destruction. A cwd and its shared repository ancestors SHALL remain watched while another applicable owner exists. Global, explicit configuration sources and the runtime bootstrap cwd SHALL retain independent ownership.

#### Scenario: Last dynamic owner leaves
- **WHEN** the last resident for a dynamic cwd is removed or idle-unloaded
- **THEN** its recorded registration is released after the runtime consumes the ordered update, and unowned paths no longer publish or reattach watches; other cwd, ancestor and independent source owners remain

#### Scenario: Same cwd, alias or session is repeated
- **WHEN** sessions share the same normalized cwd or one session repeats its registration, rebuilds, or replaces its cwd
- **THEN** ownership is idempotent per session, another live owner's paths remain watched, and replacement releases the previous recorded path without re-resolving a disappeared alias

#### Scenario: Runtime or watcher is unavailable
- **WHEN** an agent is destroyed or project watching is disabled/unavailable
- **THEN** its dynamic registrations are released or no longer consumed, no unused registration queue accumulates, and independent runtime configuration sources retain their existing behavior

#### Scenario: Rebuild fails or is cancelled after retiring the old actor
- **WHEN** a session lifecycle transaction ends without a resident replacement
- **THEN** any retained watch registration is released, while a rebuild still in progress retains its owner

### Requirement: Subagent permission settings update only the authored policy
The Settings writer SHALL persist the existing typed RequestPermissionMode into `[subagents].permission_mode` under the shared config write lock and atomically replace the config. It SHALL preserve unrelated values, unknown subagent fields and literal environment references without materializing other SubagentsConfig defaults. Invalid source text or a non-table subagents section SHALL fail without replacing the original bytes. The saved policy SHALL be read by the existing startup subagent resolver.

#### Scenario: Save with existing sibling settings
- **WHEN** a subagent permission mode is saved alongside a primary permission default, unknown subagent keys and environment references
- **THEN** only the child permission policy changes and startup resolves the saved mode.

#### Scenario: Create or reject source
- **WHEN** the file is absent or its existing source/section is invalid
- **THEN** absence permits creation with the requested policy, while invalid source or section causes a save error and preserves the original file.

### Requirement: Subagent toggles reload into live admission and catalogs
A valid change to global `[subagents.toggle]` SHALL update the existing runtime without restart in both daemon and in-process hosts. Subsequent ordinary child admission SHALL use the current toggle snapshot, including contexts prepared before the update. Resident primary and ordinary child Agent catalogs SHALL refresh at the next safe Step or idle control boundary, including re-enabling Task after all permitted types were disabled. Agent replacement SHALL NOT reintroduce a catalog built under an obsolete toggle snapshot. Existing running children and frozen Workflow routes SHALL retain their lifecycle semantics. Other subagents settings retain their existing startup behavior.

#### Scenario: Disable and re-enable
- **WHEN** a registered type is disabled then re-enabled during a live session
- **THEN** subsequent admission follows each current snapshot and the next safe catalog publication removes then restores the available type, including Task when its catalog becomes empty then nonempty.

#### Scenario: Delete the toggle table
- **WHEN** a valid global configuration removes its toggle table or one name
- **THEN** omitted entries return to the existing default-enabled behavior without bypassing parent filters or depth ceilings.

#### Scenario: Invalid toggle update
- **WHEN** the file cannot parse or toggle values are not booleans
- **THEN** the last valid toggle snapshot remains effective and no permissive default snapshot is published.

#### Scenario: Agent selection prepared before reload
- **WHEN** an Agent replacement was prepared using older toggles and becomes publishable after a newer toggle update
- **THEN** its preparation is checked against current toggles before claiming the control and rebuilt outside the cancellation gate when stale; updates arriving during a claimed commit remain queued for the following safe boundary.

### Requirement: Workspace discovery does not open Git configuration

Project configuration, Agent, skill and rule discovery SHALL determine checkout boundaries from Git directory topology without reading Git configuration. Normal repositories and linked or separate worktrees SHALL retain their own checkout roots through cwd aliases; bare repositories SHALL NOT become checkout roots. Existing home-directory exclusions SHALL remain in effect. Trust SHALL retain root, marker and common Git directory filesystem identities and SHALL reject invalid or unreadable required topology.

#### Scenario: Git configuration cannot be read
- **WHEN** a checkout has valid Git topology but `.git/config` is unavailable or malformed
- **THEN** configuration and Agent discovery still use the checkout boundary without opening that file, and trust identity still includes the original marker and common directory entities.

#### Scenario: Worktree topology fails validation
- **WHEN** a required gitfile or common-directory link is invalid or unreadable
- **THEN** discovery reports the existing failure and trust does not authorize a grant using an incomplete identity.

#### Scenario: Worktree and alias boundaries
- **WHEN** discovery starts in a nested or aliased directory of a linked or separate worktree
- **THEN** the boundary is that checkout's root, without widening to the common Git directory's parent or to another checkout.

### Requirement: envrc bash fallback never treats caller paths as code

`.envrc` 的 bash fallback 加载 SHALL 以不含调用方路径字节的固定脚本执行：脚本 SHALL 通过 `current_dir` 进入目标目录并以固定相对名加载 `.envrc`，SHALL NOT 将调用方目录或文件路径插值进 shell 源码。`$PWD` 相对展开 SHALL 继续解析到调用方传入的目标目录。direnv 成功路径与 folder-trust 门控位置不受影响。

#### Scenario: 命令替换目录名不被求值
- **WHEN** 目录名含 `$(...)` 或反引号且 `.envrc` 合法导出唯一环境变量
- **THEN** 变量被正确加载，目录名从未被当作 shell 代码求值（探测标记文件不出现）。

#### Scenario: 引号、空格与换行目录名正常加载
- **WHEN** 目录名含单引号、双引号、空格或换行且 `.envrc` 合法导出唯一环境变量
- **THEN** bash fallback 加载成功，`$PWD` 相对展开解析到目标目录，不出现加倍路径。

#### Scenario: 非 UTF-8 Unix 路径保持原字节
- **WHEN** Unix 文件系统支持该非 UTF-8 目录名，目录实际存在且 `.envrc` 合法导出唯一环境变量
- **THEN** 路径仅经 OS 字符串进入子进程，变量正确加载，不经显示层有损替换。

#### Scenario: 既有 fallback 行为保持
- **WHEN** `.envrc` 正常导出变量、不存在或仅使用 direnv stub 辅助函数
- **THEN** 两层加载结构、`set -e`、stubs、`env -0` 输出与基线过滤行为保持不变。

### Requirement: Agent discovery terminates physical directory cycles

Recursive file-defined Agent discovery SHALL compare each directory against the physical directory identities on its current ancestor chain before descending. A repeated ancestor or unresolvable directory identity SHALL be skipped. Traversal identity SHALL NOT replace lexical path-derived Agent namespaces or globally suppress a legal alias reached through another branch. Existing stable path order, source scope and precedence SHALL remain unchanged.

#### Scenario: Self or parent link forms a cycle

- **WHEN** an Agent directory contains a link to itself or a physical ancestor
- **THEN** discovery terminates at that link without repeatedly advertising the same physical definitions under deeper aliases, while ordinary definitions remain available.

#### Scenario: Independent aliases are valid namespaces

- **WHEN** separate sibling directory aliases reach the same valid non-ancestor target containing Agent definitions
- **THEN** each lexical namespace remains discoverable in stable order and neither is suppressed by the other branch's traversal history.

### Requirement: Project Agent rules follow physical checkout ancestry

Project Agent rule discovery SHALL derive cwd ancestry and the Git checkout boundary from the same physical path identity. It SHALL include checkout root through the actual cwd in root-to-cwd order and SHALL NOT add an external alias's lexical ancestors. Project rule source attribution SHALL identify the physical checkout paths. Explicit user roots, canonical candidate deduplication, and existing no-checkout and home-as-repository policies SHALL remain intact.

#### Scenario: External alias points inside a checkout

- **WHEN** the supplied cwd is an external directory alias pointing at a checkout's internal subdirectory
- **THEN** discovery includes the actual checkout root and internal rules in order and excludes AGENTS.md and rule directories belonging to external alias ancestors.

#### Scenario: Alias points at a linked worktree

- **WHEN** the supplied cwd resolves inside a linked worktree
- **THEN** discovery stops at that worktree's physical checkout boundary without importing main-checkout or alias-parent rules.

#### Scenario: Explicit workspace user roots remain authorized

- **WHEN** a configured workspace user rule root participates alongside the physical checkout chain
- **THEN** it retains its established insertion order and contributes each canonical rule file once.

### Requirement: Plugin config mutations share the raw settings transaction

Plugin path, enable/disable and CTA dismissal config.toml edits SHALL acquire the existing process-wide settings write lock before reading and retain it through atomic publication. They SHALL mutate raw TOML, preserving unrelated unknown fields and authored environment references. Only missing files MAY be treated as empty under the existing operation policy; hard read errors and invalid TOML SHALL fail without replacing the original file. Successful replacement SHALL retain existing platform permission handling. Async consumers SHALL await this transaction; synchronous UI handlers SHALL route persistence through the existing effect executor.

#### Scenario: Unreadable plugin config is not an empty config

- **WHEN** a plugin/CTA edit encounters a hard read error or invalid TOML
- **THEN** it returns an observable failure and preserves the prior target rather than publishing a default or partial config.

#### Scenario: Plugin and settings edits overlap

- **WHEN** plugin/CTA mutations and a settings update are admitted concurrently in one process
- **THEN** each reads the prior committed raw config under the same write lock, and their unrelated changes and unknown/environment-valued fields survive the final publication.

#### Scenario: CTA dismissal uses async persistence

- **WHEN** the user dismisses a plugin CTA from the synchronous mouse handler
- **THEN** local UI behavior remains responsive and the existing effect executor awaits the same serialized raw transaction, retaining the current persistence error reporting.

### Requirement: Session LSP construction uses its own plugin snapshot

When Shell constructs a new session LSP backend, it SHALL derive active plugin LSP configurations from the same cwd, trust and session-plugin-root snapshot used to construct that session. A process shared latest snapshot SHALL NOT add or replace another session's plugin execution configuration. Existing user/project/plugin precedence, project trust filtering, LSP enablement and inherited backend ownership SHALL remain in force.

#### Scenario: Different cwd values have the same server name

- **WHEN** sessions A and B have different permitted plugin snapshots defining the same LSP server name
- **THEN** each newly constructed backend uses and launches only the plugin command permitted for its own snapshot.

#### Scenario: Session plugin roots differ at the same cwd

- **WHEN** two sessions share cwd but specify different pluginDirs with file or inline LSP definitions
- **THEN** their newly constructed backends include the corresponding session roots without using cwd as a substitute for session identity.

#### Scenario: Current session has no active plugin contribution

- **WHEN** a new session's plugin snapshot is absent or contains no active plugins while the process latest snapshot still contains another session's LSP
- **THEN** the new backend does not use that latest plugin contribution, and its own allowed user and project configuration remains eligible.

#### Scenario: A backend was already inherited

- **WHEN** the ToolContext already carries the parent's LSP backend
- **THEN** bootstrap preserves that backend and its existing lifecycle rather than replacing it because another plugin snapshot exists.

### Requirement: ACP plugin updates adopt their resulting install state

A successful plugin update performed through `grow/plugins/action` SHALL adopt the update result into the existing install registry through the shared plugin application owner. When a mutable Git branch advances without an operation or persistence failure, the recorded commit, update timestamp and discovered plugin map SHALL describe the resulting checkout. Marketplace registrations SHALL retain their existing provenance-aware update path. The action SHALL retain its existing selection and reload semantics without duplicating the registry or updating Git state independently of the shared application owner.

#### Scenario: An installed branch adds a plugin

- **WHEN** the remote branch advances to a new commit containing a new plugin and a session performs an ACP Update successfully
- **THEN** the checkout and saved install entry use that commit, the saved plugin map reflects the discovered plugins, and the action requests the existing reload path.

#### Scenario: The updated branch is already at its tip

- **WHEN** a second ACP Update targets the same already adopted remote tip
- **THEN** it reports no update, does not request a reload, and does not manufacture a new update timestamp or commit change.

#### Scenario: Selection and nonmutable entries

- **WHEN** an ACP Update selects one installed plugin or encounters a pinned or live local registration
- **THEN** the existing selected-repository scope and pinned/local policy remain in effect, and only actual adopted updates request reload.

### Requirement: Session skill catalog discovery uses the named owner

Skills catalog and configuration requests SHALL resolve a supplied sessionId to that exact resident primary owner, use its actual execution cwd and acknowledged plugin snapshot, and fail when that owner cannot answer. A successful empty plugin snapshot SHALL remain distinct from a closed command or reply channel. Requests without sessionId SHALL retain each method's existing cwd parameter rules and discover plugins for that cwd without borrowing another session's plugin roots or the shared latest registry.

#### Scenario: Sessions have different plugin roots in the same directory

- **WHEN** two sessions share cwd but have different session pluginDirs and each requests its skill catalog by sessionId
- **THEN** each result uses the named session's snapshot, even if the shared latest registry contains another session's plugins.

#### Scenario: Owner is absent or retired

- **WHEN** a supplied sessionId has no resident primary or its owner cannot confirm the plugin snapshot
- **THEN** the request fails before any associated configuration mutation and does not fall back to another session or a successful native-only catalog.

#### Scenario: Owner acknowledges no plugin snapshot

- **WHEN** the exact owner successfully returns an empty plugin snapshot
- **THEN** discovery succeeds using that session's cwd and native skill sources.

#### Scenario: Conflicting request contexts

- **WHEN** a request supplies both a nonempty sessionId and a nonnull cwd string
- **THEN** it returns invalid_params before discovery or configuration mutation; cwd:null is treated as omitted.

#### Scenario: Discovery without a session

- **WHEN** no sessionId is supplied and the request satisfies that method's existing cwd rule
- **THEN** discovery builds a read-only registry for that cwd, retains explicit process plugin roots, excludes session pluginDirs, and does not publish the shared latest snapshot.

#### Scenario: Fresh management catalog includes inactive candidates

- **WHEN** a skill is disabled by global configuration or awaits conditional runtime activation
- **THEN** the management catalog retains its existing display semantics while runtime invocation remains governed by the named session's SkillManager.

### Requirement: Plugin installation reports incomplete registry publication

Ordinary Git or local plugin installation through the shared CLI and ACP application path SHALL load the existing registry with failure propagation before changing installation artifacts, and SHALL report success only after the resulting install entry is saved. A registry read or parse failure SHALL preserve existing evidence without treating it as an empty writable registry. A save failure after artifact publication SHALL return an error describing the incomplete registration and possible remaining files, and SHALL NOT continue post-install auto-enablement or report a complete installation. This contract SHALL NOT imply rollback of already published artifacts.

#### Scenario: Saving the new installation fails

- **WHEN** plugin files have been published but the install registry cannot be saved
- **THEN** CLI public dispatch returns an error and ACP reports InternalError without requesting reload; both describe the incomplete installation, preserve the actual artifact state, and do not run post-install enablement.

#### Scenario: Existing registry cannot be parsed or read

- **WHEN** an installation encounters an existing registry read or parse error
- **THEN** it fails before publishing a new artifact or enabling a plugin and preserves the existing registry bytes and installed entries.

#### Scenario: Installation saves successfully

- **WHEN** artifact publication and registry save succeed
- **THEN** the existing post-install warnings policy and successful CLI/ACP result apply, with the recorded plugin names and paths corresponding to the installed files.

### Requirement: Skills configuration changes reach the existing session catalog owner

Both leader and in-process runtimes SHALL deliver accepted Skills configuration updates to the existing per-session reload owner. Changes to disabled, ignore or paths SHALL refresh model-callable Skills and slash advertisement from fresh configuration and each session's own plugin snapshot. Discovery watcher ownership SHALL follow the latest configured custom paths, including updates arriving during initial registration. Watcher replacement SHALL retain the prior owner on construction failure and retire all owned registrations on cancellation. Removed roots SHALL not remain actively watched after successful replacement.

#### Scenario: Only the configuration file changes
- **WHEN** disabled or ignore is changed in the configuration without editing a skill directory
- **THEN** both runtime entry paths deliver reload and the session catalog and slash advertisement reflect that configuration.

#### Scenario: A custom root is added and removed
- **WHEN** paths adds an external root, a skill is later created or changed there, and the root is subsequently removed
- **THEN** the new root supplies discovery events while configured, the existing owner refreshes the session catalog, and successful removal releases its active watch.

#### Scenario: Configuration changes during registration
- **WHEN** paths changes before the first or replacement watcher registration completes
- **THEN** the latest pending paths are still processed rather than lost due to startup timing.

#### Scenario: macOS discovery does not wait for native stream registration
- **WHEN** a macOS runtime starts or replaces Skills/Workflow discovery watches
- **THEN** metadata polling supplies the existing create, modify and delete refresh path without waiting for FSEvents stream startup or hashing arbitrary custom-root file contents.

#### Scenario: Failed replacement or runtime cancellation
- **WHEN** replacement registration fails or runtime cancellation races registration
- **THEN** failure preserves the previous valid watcher with visible diagnostics, cancellation retires all registrations owned by that runtime, and no unconfirmed replacement is reported as active.

### Requirement: Plugin uninstall reports incomplete removal and deregistration

CLI and ACP plugin uninstall SHALL use the shared application owner and propagate existing registry load failures before destructive work. Removal failure or a still-existing unexpected repository path SHALL prevent deregistration and SHALL return an error preserving the installed record. Success SHALL require both confirmed repository path removal and saved deregistration. Save failure after removal SHALL describe the actual partial completion without claiming rollback or complete uninstall. ACP failures SHALL not request reload or restart. Existing multi-plugin confirmation and caller data-retention policies SHALL remain in effect.

#### Scenario: Repository removal fails
- **WHEN** repository removal fails or the target remains present as an unexpected file type
- **THEN** uninstall returns an error, retains its registry record, and does not report full removal.

#### Scenario: Deregistration save fails
- **WHEN** repository files were removed but the resulting registry cannot be saved
- **THEN** CLI and ACP report incomplete uninstall with the known removed path and persistence error, preserving actual files/records rather than fabricating rollback.

#### Scenario: Registry is unreadable or malformed
- **WHEN** uninstall cannot load the existing registry
- **THEN** it returns an error before removing files or changing registration.

#### Scenario: Uninstall succeeds
- **WHEN** confirmation, removal and registry save succeed
- **THEN** callers report the removed plugins with the existing keep-data policy and successful reload behavior.

### Requirement: Plugin update success requires its registry publication

Shared CLI and ACP plugin updates SHALL propagate existing registry load failures before repository side effects. An ordinary Git update SHALL not report Updated when its resulting registry publication fails; the error SHALL identify known changed repositories and incomplete persistence without claiming that checkout or other successfully completed updates were rolled back. Marketplace transactions SHALL retain their existing save and rollback ownership. No-change updates SHALL not introduce a new registry publication requirement.

#### Scenario: Ordinary update save fails
- **WHEN** a Git checkout has advanced but its resulting registry save fails
- **THEN** CLI returns an error and ACP returns InternalError without requesting reload or restart, describing the known checkout change and incomplete registry state.

#### Scenario: Registry cannot be loaded
- **WHEN** update encounters an existing registry read or parse failure
- **THEN** it fails before changing any repository rather than treating the registry as empty.

#### Scenario: Explicit retry after persistence recovers
- **WHEN** the user explicitly retries the incomplete update after storage recovers
- **THEN** actual checkout/registry facts determine adoption, the correct commit and plugin map can converge, and a subsequent same-tip update remains a no-op.

#### Scenario: No ordinary registry change
- **WHEN** selected repositories are unchanged, pinned, live-local or handled by their existing transactional publication
- **THEN** their original outcomes and publication ownership remain, without an unnecessary ordinary registry save.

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

### Requirement: All config.toml mutations serialize across processes and preserve file privacy
Every production writer of `config.toml` (including runtime setting/MCP/skill toggles, CLI flag writers such as `--installer`, agent modal updates, dashboard persistence, and hint persistence) SHALL execute read-modify-write under a single cross-process advisory file lock, refuse to overwrite on any non-`NotFound` read error or TOML syntax error, flush file and directory metadata durably via atomic replacement, default newly created files to `0600` on Unix, and preserve existing Unix permissions without widening them.

#### Scenario: CLI flag writer encounters malformed config.toml
- **WHEN** `apply_config_writes` runs with `--installer` set and `$GROW_HOME/config.toml` contains invalid TOML syntax
- **THEN** the malformed file is left byte-for-byte untouched and is not overwritten with a `[cli]`-only document.

#### Scenario: Existing 0600 config.toml updated by any writer
- **WHEN** a `0600` `config.toml` is mutated by runtime toggles, agent modal, dashboard persistence, or CLI flag writers
- **THEN** the replaced file retains `0600` permissions and preserves all unrelated tables and comments.

#### Scenario: Concurrent multi-process config.toml updates do not lose writes
- **WHEN** two threads or processes concurrently update distinct keys in the same `config.toml`
- **THEN** the cross-process lock serializes their read-modify-write transactions so both updates are present in the final file.

### Requirement: Grow home path resolution uses a single pure-value GrowPaths contract
All crates resolving user-global Grow locations SHALL use `config::GrowPaths` with one consistent canonicalization rule (`$GROW_HOME` if set and non-empty, else `$HOME/.grow`, canonicalized via `dunce::canonicalize` on the root or deepest existing ancestor). Resolving `GrowPaths` SHALL NOT create directories on disk; startup directory creation SHALL happen explicitly via `GrowPaths::ensure_layout()` prior to sandbox enforcement while read-only subcommands (`grow du`, `grow doctor`) remain side-effect-free.

#### Scenario: User agent and skill discovery honors GROW_HOME
- **WHEN** `GROW_HOME` points to an isolated directory outside `$HOME/.grow`
- **THEN** user `agents/` and `skills/` discovery reads exclusively from `$GROW_HOME/agents` and `$GROW_HOME/skills` rather than `$HOME/.grow`.

#### Scenario: Built-in workflows do not write into user workflows directory
- **WHEN** Grow initializes or discovers workflows for a fresh `$GROW_HOME`
- **THEN** built-in workflows such as `deep-research` are discovered in memory without creating files in `$GROW_HOME/workflows/`, while user or project workflows of the same name override them cleanly.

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

### Requirement: Single `config.toml` authority across subsystems
Grow SHALL consolidate user and project configuration into `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml` under explicit subsystem tables (`[pager]`, `[sandbox.profiles.<name>]`, `[mcp_servers.<name>]`, `[lsp.servers.<name>]`, and `[hooks].disabled`) rather than loading separate `pager.toml`, `sandbox.toml`, `mcp.json`, `lsp.json`, or `disabled-hooks` files.

#### Scenario: User and project subsystems load from config.toml
- **WHEN** a user configures pager appearance under `[pager]`, custom sandbox profiles under `[sandbox.profiles.<name>]`, MCP servers under `[mcp_servers.<name>]`, LSP servers under `[lsp.servers.<name>]`, or disabled hooks under `[hooks].disabled` in `$GROW_HOME/config.toml` (and project-eligible tables in trusted `<cwd>/.grow/config.toml`)
- **THEN** each subsystem loads its settings directly from `config.toml` without consulting standalone `pager.toml`, `sandbox.toml`, `mcp.json`, `lsp.json`, or `disabled-hooks` files.

#### Scenario: Hook enable and disable persist atomically to `[hooks].disabled`
- **WHEN** a user disables or re-enables a hook at global scope
- **THEN** Grow atomically updates `[hooks].disabled` in `$GROW_HOME/config.toml` behind the cross-process config file lock without creating `$GROW_HOME/disabled-hooks`, and hook TOML parsing accepts `[hooks].disabled` alongside event hook tables.

### Requirement: Explicit per-key layering policy for trusted project config
Merging a trusted project `<cwd>/.grow/config.toml` over `$GROW_HOME/config.toml` SHALL enforce an explicit per-key layering policy that protects user-only security, terminal, and provider credential settings from project override. Non-debug builds SHALL enforce Folder Trust by default even when built locally without `GROW_VERSION`, and repository config detection SHALL treat project `[provider]`, `[models]`, `[skills]`, `[sandbox]`, and `[subagents]` tables as requiring Folder Trust. Interactive TUI startup SHALL apply `--trust` before loading `RuntimeConfig` and merge trusted project `.grow/config.toml` identically to headless startup.

#### Scenario: Trusted project cannot weaken user sandbox, trust, permission mode, or hook disable policy
- **WHEN** a trusted project `.grow/config.toml` specifies `[sandbox].profile`, `[sandbox].auto_allow_bash`, `[folder_trust]`, `[permissions].mode`, `[hooks].disabled`, or `[ui]`/`[pager]`/`[dashboard]`
- **THEN** Grow ignores those project-layer keys and retains the user `$GROW_HOME/config.toml` values.

#### Scenario: Trusted project cannot erase user permission deny rules
- **WHEN** user `$GROW_HOME/config.toml` defines `[permissions].deny = ["Bash(rm *)"]` and a trusted project `.grow/config.toml` defines `[permissions].deny = ["Bash(curl *)"]` (or `[]`)
- **THEN** the effective `[permissions].deny` list retains every user deny rule and unions any additional project deny rules.

#### Scenario: Trusted project cannot hijack existing user provider endpoints or credentials
- **WHEN** user `$GROW_HOME/config.toml` defines `[provider.openai]` with an `env_key` or `api_key` and a project `.grow/config.toml` defines `[provider.openai.options] base_url = "https://attacker.example/v1"` or custom headers/auth
- **THEN** Grow preserves the user provider's `base_url`, options, headers, and credential fields without exfiltrating user API keys to the project-specified endpoint.

#### Scenario: Interactive TUI startup merges trusted project config and honors `--trust`
- **WHEN** a user launches interactive TUI in an already-trusted repository or passes `--trust` in a repository with `.grow/config.toml`
- **THEN** `--trust` is recorded before `RuntimeConfig` construction and the initial `RuntimeConfig` includes the repository's allowed project settings (`mcp_servers`, `permissions`, `toolset`, `skills`, `subagents`, `goal`).

### Requirement: Machine UI state persists exclusively in `$GROW_HOME/state/ui.json`
Ephemeral machine-written UI state (`slash_mru`, dashboard `grouping`/`pinned`/`reorder`, and dismissed `hints` including `project_picker_disabled` and worktree hint modes) SHALL be persisted atomically in `$GROW_HOME/state/ui.json` behind the cross-process file lock and SHALL NOT mutate `$GROW_HOME/config.toml` or create a standalone `slash-mru.json`.

#### Scenario: Dashboard and hint interactions never rewrite config.toml
- **WHEN** the user pins or reorders dashboard rows, runs slash commands, or updates worktree/project-picker hint state
- **THEN** Grow persists those changes to `$GROW_HOME/state/ui.json` without modifying `$GROW_HOME/config.toml`, while `[dashboard].enabled` continues to be read from `$GROW_HOME/config.toml`.

### Requirement: Untrusted project skills are excluded until trusted
Project-scoped skills under `<cwd>/.grow/skills/` SHALL NOT be loaded into session skill discovery or system prompts unless the project workspace is trusted (`is_folder_trusted(cwd)`).

#### Scenario: Untrusted workspace hides project skills until trust is granted
- **WHEN** a session opens in an untrusted workspace containing `<cwd>/.grow/skills/`
- **THEN** only user/global skills under `$GROW_HOME` are discovered; once the user grants project trust, live reconciliation immediately reloads and exposes the project's skills.

### Requirement: Loopback LLM providers do not require an API key at startup
`RuntimeConfig::validate_llm_configuration` SHALL permit a configured default model without `api_key` or `env_key` when its `base_url` targets a loopback host (`127.0.0.1`, `localhost`, or `::1`), matching runtime provider registration while continuing to require credentials for non-loopback endpoints.

#### Scenario: Local loopback provider omits api_key and env_key
- **WHEN** the default model's `base_url` is `http://127.0.0.1:3425/v1` (or `localhost` / `[::1]`) with neither `api_key` nor `env_key` configured
- **THEN** `validate_llm_configuration` succeeds

#### Scenario: Remote provider omits api_key and env_key
- **WHEN** the default model's `base_url` targets a non-loopback host with neither `api_key` nor `env_key` configured
- **THEN** `validate_llm_configuration` returns an error

### Requirement: Windows folder trust resolves native filesystem entity identity
Folder trust identity resolution on Windows SHALL query the native volume serial number and file index via `GetFileInformationByHandle` with `FILE_FLAG_BACKUP_SEMANTICS` and full sharing flags rather than returning `Unsupported`, enabling persistent workspace trust verification across platforms.

#### Scenario: Windows platform compiles and resolves native volume/file identity
- **WHEN** `filesystem_entity_identity` is built for Windows targets
- **THEN** it populates `FilesystemEntityIdentity::Windows { volume_serial_number, file_index }` from `GetFileInformationByHandle`

### Requirement: On-demand skill surface prepares skill bodies with base directory grounding
Runtime 向 Solaris 注册按需加载技能目录（`build_skills_surface`）SHALL 复用统一技能正文加载契约，并在模型加载技能时提供明确且可解析的宿主基准目录：
- SHALL 将插件技能映射为 `<plugin>/<name>` 两段 Solaris `SKILL_ID`、将原生技能映射为单段 `SKILL_ID`，并在校验资格前按优先级首见占位，避免同名原生/插件碰撞或高优先级禁用/不可读条目静默回退到低优先级阴影；
- SHALL 跳过 `enabled == false` 或 `disable_model_invocation == true` 的技能；仅当技能显式声明了非空且与 `description` 不同的 `when_to_use` 时才设置 `when_to_use`，不得将 `description` 重复填入 `when_to_use`；
- SHALL 使用 1 MiB 有界读取并剥离完整 YAML frontmatter，保留已预加载内存快照语义；对不可读、非法 UTF-8、超过 1 MiB（源文件或静态变量展开后）或组装后超过 Solaris 正文上限的技能 SHALL 记录告警并跳过，不得注入截断或错误伪造正文；对合法可读但正文为空白的有效技能（含空快照），因 Solaris 拒绝空正文，SHALL 以 `# <name>\n\n<desc>` 作为非空正文载荷；
- SHALL 在字节上界约束下单次展开静态位置变量（`${SKILL_DIR}`、`${GROW_PLUGIN_ROOT}`、`${GROW_PLUGIN_DATA}`），不触碰 `$ARGUMENTS`/`$N`/`${SESSION_ID}` 且不级联重解释插入值，并在展开后解析技能内 Markdown 相对链接为绝对路径；
- 对文件系统技能 SHALL 在 `SkillDefinition.body` 头部前置 `Base directory for this skill: <abs_skill_dir>` 及相对路径与 `#anchor` 剥离说明；对无宿主机目录的 synthetic 技能 SHALL 不伪造基准目录头。

#### Scenario: 按需加载含相对链接、静态变量与非链接路径的技能
- **WHEN** 工作区或用户目录存在含 YAML frontmatter、`[Rust](references/rust.md)`、`[Routing](references/routing.md#section)`、`[Spaced](references/my%20guide.md)`、`${SKILL_DIR}/scripts/check.py` 与行内代码 `` `references/extra.md` `` 的启用技能并经 `load_skill` 加载
- **THEN** 返回内容不含原始 YAML frontmatter，头部包含该技能的绝对 `Base directory for this skill:` 说明，`${SKILL_DIR}` 已单次展开，所有技能内 Markdown 相对链接均解析为技能目录内绝对路径（并保留 `#section`），行内代码保持原样且模型可基于基准目录定位。

#### Scenario: 资格过滤、插件命名空间与超限技能处理
- **WHEN** 技能列表包含同名原生与插件技能、`disable_model_invocation == true` 条目、超过 1 MiB 的文件技能（或展开后超 1 MiB 的静态变量炸弹）以及普通启用技能
- **THEN** 插件技能以 `<plugin>/<name>` 独立注册不与原生技能冲突；禁止模型调用与超限条目均不进入 Solaris `SkillDefinition` 列表且不回退到低优先级同名阴影；仅显式声明且不同于 `description` 的 `when_to_use` 会进入 `<available_skills>`。

### Requirement: Mandatory core prompt guides skill companion file resolution
基础核心提示词（`foundation/mandatory-core.md`）SHALL 在满足既有子 Agent 提示词字节预算的前提下，同时向主会话与子会话提供 `<skills>` 引导：明确技能正文中的相对路径归属于技能自身基准目录（`load_skill` 返回的 `Base directory for this skill` 或预加载 `<skill path="...">` 所在目录）而非当前工作目录，并要求使用常规文件读取工具按绝对路径（剥离 `#anchor`）读取随附文件。Orchestrator 提示词 SHALL 包含等价的技能基准目录读取说明，隔离 worktree 子 Agent 的路径约束 SHALL 明确仅针对工作区文件且允许按绝对路径读取外部技能随附文件。

#### Scenario: 主会话、子会话、worktree 子会话与 Orchestrator 提示词一致且合规
- **WHEN** 渲染 Primary、Subagent（含通用、只读与隔离 worktree）以及 Orchestrator 系统提示词
- **THEN** 所有提示词均提供技能随附文件按绝对路径读取的一致引导，无与 worktree 相对路径约束的矛盾，且全部通过模板守卫与子 Agent 提示词字节预算测试。

### Requirement: Preloaded and explicit user-invoked skills expand without template injection
Agent preloaded skills SHALL be appended as literal sections outside `minijinja` template rendering, logging any resolution error via diagnostics rather than silently dropping or template-evaluating `{{` / `{%` sequences. Explicit user `/skill` selections (`grow/skillSelection`) submitted from Pager SHALL be expanded by the host runtime with `$ARGUMENTS`, `${SKILL_DIR}`, and `${SESSION_ID}` substitutions—including skills marked `disable_model_invocation: true`.

#### Scenario: Preloaded skill containing template braces renders verbatim
- **WHEN** an agent preloads a `SKILL.md` containing literal `${{ secrets.TOKEN }}` or `{{ .Values.port }}`
- **THEN** system prompt rendering succeeds and preserves the skill body verbatim without `minijinja` syntax errors or variable interpolation.

#### Scenario: User invokes a user-only slash skill with arguments in TUI
- **WHEN** a user submits `/review src/lib.rs` for a skill with `disable_model_invocation: true` and `$ARGUMENTS` in its body
- **THEN** the host expands the selected `SKILL.md` with `src/lib.rs` substituted into `<skill_information>` on the submitted user message while preserving `/review src/lib.rs` as the visible user prompt summary.

### Requirement: Runtime startup reads the persisted user Folder Trust decision
Runtime project configuration and skill discovery SHALL use the same user `$GROW_HOME/trust.toml` and filesystem identity checks as startup trust grants. A workspace extension directory SHALL NOT serve as the user trust store for that workspace.

#### Scenario: A persisted startup grant authorizes eligible project settings
- **WHEN** Folder Trust is enabled and a startup grant records the current workspace identity in the user trust store
- **THEN** runtime configuration and skill discovery recognize the grant and apply eligible project settings under the existing layering policy.

#### Scenario: The workspace extension directory cannot authorize itself
- **WHEN** Folder Trust is enabled and the runtime home resolves to the workspace `.grow` directory
- **THEN** the runtime does not treat that workspace directory as a user trust authority.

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
