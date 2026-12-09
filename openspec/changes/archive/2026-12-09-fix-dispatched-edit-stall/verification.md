## 现场与修复范围

本机 Grow 3.0.4 会话先收到用户消息，随后为受保护的 search_replace 创建正式审批。会话日志记录该审批在约 1 秒后通过，随后调用开始派发，保留原 interactionId。约 95 秒后会话关闭，执行结果记为未知。编辑前会同步捕获工作区。该工作区为 Grow 主目录，之前成功生成的同会话快照包含 190,257 个 state/checkpoints 下的文件。检查现场全程只读。

## 验证

使用当前工作区的 Cargo.lock 和本机缓存的 Solaris 1.1.1，执行：

```sh
cargo test --locked --offline -p grow-runtime --lib --test e2e_runtime -- shadow_git_checkpoints approved_edit_with_retained solaris_v0_12_tool_lifecycle e2e_tool_approval_diff protected_path_gate
```

本机通过 Cargo 命令行参数选用已有的 rsproxy 离线缓存。9 个单元测试、1 个端到端测试通过。

- 待审批到派发的状态转换覆盖保留交互 ID 与旧 queued 标记的组合，原生 ask_user 在派发后仍可等待回答。
- 真实 Git 快照覆盖 Grow 主目录、含特殊字符的嵌套主目录、污染旧快照及托管工作树。预览与实际回退一致，用户配置可还原，机器文件保持现场内容。
- 端到端测试使用脚本模型和真实 search_replace，在包含 Grow 主目录的临时工作区批准编辑、观察运行状态、检查写入结果并回退文件。
- OpenSpec 归档前严格校验通过。实际生产会话已关闭，测试没有重放用户的配置编辑。
