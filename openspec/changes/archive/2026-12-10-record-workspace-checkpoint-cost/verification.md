## 现场

Grow 3.0.5 的一次会话以用户主目录为工作区。同批两条 shell 调用分别检查系统与代理端口、列出已安装应用。会话日志记录模型约 4.77 秒完成响应，两条调用均已派发。现场采样时，shadow Git 的 `git add -A` 已运行至少 190 秒，两条调用都还没有返回。该数字是本次快照的耗时下限，日志未记录两条 shell 各自的进程启动时间。采样中的 Git 命令已带有 Grow 运行目录的排除规则。

## 实现与回退约束

[`wrap_native_tool` 和 `is_workspace_checkpoint_tool`](../../../../crates/grow-runtime/src/tools.rs) 在执行 shell 前按工具名匹配，持有 `file_snapshots` 互斥锁调用 `capture_point_if_missing`。同一安全点成功捕获一次后会复用。并行派发的调用可能一起等待首次捕获。

[`snapshot_current_tree`](../../../../crates/grow-runtime/src/storage.rs) 从空索引执行 `git add -A`。以用户主目录为工作区时，即使排除了 Grow 运行目录，其他未忽略的文件仍进入扫描范围。后续方案需要明确哪些文件可回退，并验证回退能移除新增文件、还原被修改或删除的文件。[现有回退契约](../../../specs/session-timeline/spec.md#requirement-shadow-git-rewind-checkpoints-capture-file-edit-and-shell-mutations)
