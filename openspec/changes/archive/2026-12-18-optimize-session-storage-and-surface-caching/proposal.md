## Why

审计 `crates/grow-runtime` 的会话列表/检索、会话打开与实时事件投影路径发现四处高开销宿主瓶颈：

1. **会话列表与离线元数据读取每次新建 OS 线程 + Tokio Runtime + 临时 `AgentServer` + $O(N)$ `realpath`**：`RuntimeController::list_sessions`（`controller.rs:3344`）调用同步 `list_sessions_in`（`storage.rs:830`），每次执行都通过 `run_maintenance_async` `std::thread::spawn` 新线程、构建全新的 `current_thread` Tokio Runtime、创建并关闭临时 `AgentServer`，且在过滤 `cwd` 时对每条历史会话重复调用 `dunce::canonicalize(&meta.cwd)`（几百个会话即触发几百次深层文件系统 `realpath` 系统调用）。
2. **`search_sessions_in` 全盘逐行堆分配 + JSON 反序列化再序列化**：`storage.rs:852-936` 单线程串行扫描所有历史会话 `journal.jsonl`，对每一行分配整行 `to_ascii_lowercase()`，命中 `"session:meta"` / `"conversation:main"` 时更执行 `serde_json::from_str::<Value>` 再 `serde_json::to_string` 二次序列化，百 MB 级历史日志下产生巨大瞬时分配与延迟。
3. **`build_skills_surface` 每次重建目录都同步全量重读所有 `SKILL.md` 文件**：当切换工作目录、新建不同参数会话或触发配置热重载时，`presets.rs:405-504` 对每个启用技能同步读盘、剥离 YAML 头并展开内部链接，未利用文件元数据（`mtime`、`len`、`dev`、`ino`）复用未变更技能定义。
4. **每次打开会话重复构建与递归规范化内置工具 JSON Schema，且子代理 `usage` 事件冗余重算主会话 `read_context_info`**：`build_session_toolset` 每次打开/切回/`fork` 会话都重新序列化并递归清洗几十个内置工具输入 Schema；`publish_live_usage_and_goal`（`controller.rs:7666`）在后台子代理每步 `usage` 事件上也无条件重算主会话 `read_context_info(session)`。

## What Changes

- **复用维护态 `AgentServer` 与去重快速 `cwd` 过滤**：
  - 在 `RuntimeController` 中按 `grow_home` 懒初始化并复用长生命周期只读维护态 `AgentServer`（在 `shutdown()` 时统一关闭），新增异步 `list_sessions_async` / `search_sessions_async` 并在同步桥接路径中优先复用已打开会话的 `server` 或缓存的维护态 `server`。
  - 在 `list_sessions_via_server` 中对 `filter_cwd` 采用“原始字符串直等 → 去重 `cwd` 哈希表缓存一次 `canonicalize`”的两级过滤，将 $O(N_{\text{sessions}})$ 次 `realpath` 系统调用降至 $O(U_{\text{unique\_cwds}})$（常见同项目下仅 1 次）。
- **零分配 ASCII 大小写不敏感扫描与受控并行 `search_sessions_in`**：
  - 用零分配字节级 ASCII 大小写不敏感子串匹配替代整行 `to_ascii_lowercase()`；仅当匹配位置可能落在 `"session:meta"` 或 `"conversation:main"` 元数据区时才执行精确 JSON 过滤；对未命中元数据的候选会话日志使用受控工作线程池（至多 4 线程）并行流式扫描，保持按 `updated_at_ms` 降序的确定性输出顺序。
- **技能 `SKILL.md` 元数据指纹缓存与内置工具 Schema 归一化缓存**：
  - 在 `presets.rs` 为文件系统技能引入以规范化参数 + 文件 `(len, mtime, dev, ino)` 为键的进程级有界 LRU/HashMap 缓存，未变更的 `SKILL.md` 零磁盘读取直接命中已装配正文。
  - 在 `tools.rs` 缓存按工具名与原始 Schema 指纹索引的 `normalize_schema_const_to_enum` 结果，消除每次打开会话对几十棵 JSON Schema 树的重复递归克隆改写。
  - 在 `controller.rs` 的 `publish_live_usage_and_goal` 中新增 `update_main_context: bool` 门控，仅在 `cid == "main" || force` 时调用 `read_context_info(session)`。
- 对外 API 返回结果与排序规则 100% 保持不变，`.openspec.yaml` 设置 `skip_specs: true`。

## Impact

- 修改 `crates/grow-runtime/src/{storage.rs,controller.rs,presets.rs,tools.rs}` 及对应单元性能/正确性回归测试。
