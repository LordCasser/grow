## 1. 会话枚举、维护态 Server 复用与零分配并行检索

- [x] 1.1 在 `crates/grow-runtime/src/{storage.rs,controller.rs}` 与 `crates/codegen/pager/src/app/root/effects/{mod.rs,helpers.rs}` 中为 `RuntimeController` 引入可复用的懒加载维护态 `AgentServer`（随 `shutdown` 释放）及异步 `list_sessions_async` / `search_sessions_async`，并在 `list_sessions_via_server` 中以“字符串直等快速路径 + 唯一 `cwd` 局部规范化缓存”替代逐会话重复 `dunce::canonicalize`。
- [x] 1.2 重构 `crates/grow-runtime/src/storage.rs` 中的 `search_sessions_in`、`search_sessions_from_entries` 与 `journal_line_matches_non_meta`：采用复用行缓冲（`read_line`）+ 零分配字节级 ASCII 大小写不敏感匹配 + `std::thread::scope` 受控并行扫描（`<= 4` 线程），保持命中集合与排序 100% 等价。

## 2. 技能目录树指纹缓存、无锁原地 Schema 归一化与主上下文估算门控

- [x] 2.1 在 `crates/grow-runtime/src/{live_config.rs,presets.rs}` 为 `build_skills_surface` 增加严格遵循 `skill.body` 内存快照优先、且联合 `SKILL.md` 文件元数据（`len`、`mtime_ns`、`dev`/`ino`）与 `skill_dir` 有界目录树元数据摘要（`hash_bounded_dirs(&[dir], 3)`）的有界缓存，使未变更技能零正文读取命中，而 `SKILL.md` 替换或伴随文件增删改均即时失效重算。
- [x] 2.2 在 `crates/grow-runtime/src/tools.rs` 保持无锁零额外克隆的原地 `normalize_schema_const_to_enum(&mut parameters)`（移除负收益全局锁缓存），并在 `crates/grow-runtime/src/controller.rs` 的 `publish_live_usage_and_goal` 中仅在 `cid == "main"`（或强制刷新）时调用 `read_context_info(session)`。
- [x] 2.3 编写回归与对抗性单元测试（覆盖软链/同目录 `list_sessions` 过滤等价性、多线程 `search_sessions_in` 元数据噪声排除与保序、`skill.body` 快照优先、`SKILL.md` 原子替换及伴随文件增删导致的链接解析缓存失效、原地 `normalize_schema_const_to_enum`），并跑通 `grow-runtime` 测试套件。
