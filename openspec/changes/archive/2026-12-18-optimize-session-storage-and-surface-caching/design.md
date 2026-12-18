## Context

`grow-runtime` 在单进程多会话 TUI 模式下会频繁执行 `/sessions`、`/dashboard` 会话枚举与全文搜索、会话创建/`fork`/切换、以及最多 16 个子代理并发采样。当前这几条路径在功能正确性优先的初次迁移中保留了大量按调用全量重建的逻辑，可通过缓存不可变/未变更中间产物与零分配扫描直接消除。

## Goals / Non-Goals

- **Goals**:
  - 消除 `RuntimeController` 会话列表/检索中的每次调用临时 `AgentServer` 实例构造、阻塞线程运行时创建与 $O(N)$ `realpath` 系统调用。
  - 将 `search_sessions_in` 的常规日志行扫描降至零堆分配（复用单缓冲行读取 + 原地 ASCII 大小写不敏感字节窗口匹配），并利用多核并行提速大日志目录检索。
  - 让未修改的技能目录在跨会话创建与配置对账时实现零文件正文读取命中，同时严格保证内存预加载快照优先与伴随文件变更即时失效。
  - 消除后台子代理 `usage` 事件对主会话上下文估算的无效调用。
- **Non-Goals**:
  - 不引入独立 SQLite FTS 索引守护进程，也不为低频且单会话仅一次的内置工具 JSON Schema 归一化引入全局互斥锁 + 深拷贝缓存（原地无锁 `&mut Value` 递归改写本身已是零锁零额外克隆的最优解）。

## Decisions

1. **`RuntimeController` 内置懒加载维护态 `AgentServer` + `cwd` 规范化缓存**：
   - `RuntimeController` 新增 `maintenance_server: parking_lot::Mutex<Option<Arc<AgentServer>>>`，首次在池中无活跃会话却需要执行 `inspect_session` / `list_sessions` / `delete_session` 时按 `open_maintenance_server(&self.grow_home)` 创建一次并复用，`shutdown()` 时取出并 `close().await`；Pager 侧统一走异步 `list_sessions_async` / `search_sessions_async`。
   - `list_sessions_via_server` 先计算 `wanted_raw` 与 `wanted_canon`；循环内若 `meta.cwd == wanted_raw || meta.cwd == wanted_canon` 直接命中（0 次 `stat`），否则查询局部 `HashMap<String, String>` 缓存每个唯一 `meta.cwd` 的 `dunce::canonicalize` 结果。
2. **零分配 `contains_ascii_case_insensitive` 与受控 4 线程分片搜索**：
   - 实现无分配 `contains_ascii_case_insensitive(haystack: &[u8], needle_lower: &[u8]) -> bool`：先用首字节小写/大写双候选快速跳过不匹配字节，再比对定长窗口，全程 0 次 `String` 分配。
   - 待扫描 `journal.jsonl` 列表大于等于 4 个时，按固定分块通过 `std::thread::scope` 启动 `min(4, available_parallelism, candidates.len())` 个只读扫描线程，每个线程维护复用的 `String` 行缓冲（`BufRead::read_line` + `clear()`），最终按原索引保序收集结果。
3. **内存快照优先 + 伴随目录树指纹联动的 `SKILL_BODY_CACHE`**：
   - `load_cached_skill_body_for_catalog` 首先检查 `skill.body.as_ref()`（内存预加载快照严格优先于磁盘文件，且跳过含 `://` 的虚拟路径）。
   - 缓存键 `SkillBodyCacheKey` 包含 `(path, len, modified_ns, dev, ino, dir_tree_hash, plugin_root, plugin_data)`，其中 `dir_tree_hash` 复用 `live_config::hash_bounded_dirs(&[skill_dir], 3)`（纯目录树元数据哈希，零文件正文读取），确保：
     - `SKILL.md` 原地编辑或原子 `rename` 替换立即失效；
     - 在不触碰 `SKILL.md` 的前提下新增、重命名或删除 `references/*.md`、`scripts/*` 等相对链接伴随文件时，缓存同样立即失效并重新解析相对 Markdown 链接。
4. **原地无锁 Schema 归一化与子代理 `usage` 上下文重算隔离**：
   - 内置工具 Schema 归一化保持无锁原地 `normalize_schema_const_to_enum(&mut parameters)`，零跨会话锁竞争、零整树 `Value::clone` 放大。
   - `publish_live_usage_and_goal` 增加 `refresh_main_context: bool` 参数：`"usage"` 与 `"turn_completed"` 仅在 `cid == "main"` 时重算 `read_context_info(session)`。
