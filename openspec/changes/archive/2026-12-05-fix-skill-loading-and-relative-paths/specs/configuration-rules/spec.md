## MODIFIED Requirements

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

## ADDED Requirements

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
