## REMOVED Requirements

### Requirement: Skill resources load progressively through the same tool
**Reason**: Grow v3 delegates `load_skill` to Solaris's built-in `{ id }`-only (`additionalProperties: false`) tool; companion files are no longer loaded through a separate `load_skill.resource` parameter.
**Migration**: Replaced by `Skill companion resources are read via ordinary file tools after load_skill` below and `On-demand skill surface prepares skill bodies with base directory grounding` in `configuration-rules`.

## ADDED Requirements

### Requirement: Skill companion resources are read via ordinary file tools after load_skill
在 Grow v3（Solaris 内置工具面）中，`load_skill` SHALL 仅按 `{ id }` 加载所选技能的主 `SKILL.md` 正文（不含额外 `resource` 参数），并在返回正文中附带技能的宿主基准目录说明与已解析的技能内绝对路径链接；随附参考文档与脚本（如 `references/*`、`scripts/*`、`assets/*`）SHALL 由模型按需通过常规文件读取工具（`read_file` / `hashline_read`）按绝对路径读取，不经由 `load_skill` 额外拉取兄弟文件、不执行脚本也不隐式递归加载。读取仍遵守既有权限边界与普通文件读取上限。

#### Scenario: 主指令加载后按需读取随附参考文档
- **WHEN** 模型先调用 `load_skill({ id })` 获取技能主指令，随后需要其中引用的 `references/rust.md`
- **THEN** `load_skill` 仅返回主指令（带 `Base directory for this skill` 头部与解析后的绝对路径），不包含未请求的兄弟文件内容；模型随后使用常规文件读取工具按绝对路径读取 `references/rust.md`。

#### Scenario: 技能无宿主机目录时仅返回主指令
- **WHEN** 所选技能为 synthetic 内存快照（无宿主机目录）
- **THEN** `load_skill` 返回其主指令且不伪造 `Base directory for this skill` 路径。
