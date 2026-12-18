## 场景验证

用 Rust 1.93.1、临时 Grow 目录和脚本化模型响应驱动真实的 Solaris 会话、工具调用与观察事件。

| 场景 | 验证 |
| --- | --- |
| 无目标时的工具列表 | 修复前 `goal_reads_follow_session_state_for_existing_and_new_children` 在新会话的可用工具表中发现 get_goal，`e2e_goal_tools_drive_completion_gate_and_settle` 的首次请求也包含该工具。修复后首次请求保留 create_goal 并移除 get_goal。`e2e_subagent_spawn_metadata_and_custom_subagent_profile` 核对委派给自定义子会话的实际请求。 |
| 目标出现、暂停和恢复 | `switching_orchestrator_to_goal_bootstraps_goal_immediately_on_next_prompt` 验证首次提示建立目标后可读。端到端测试核对 create_goal 完成后的下一次请求与目标完成后的请求。工具表测试核对 Normal 中暂停的目标、既有及新建的 explore 子会话、带目标和清除目标后的重开。 |
| 用户权限 | 工具表测试验证无目标时显式开启仍不可见，设置显式禁用后创建目标仍不可见。子会话没有 create_goal、update_goal。 |
| 同名工具失败 | `e2e_failed_goal_calls_report_their_own_execution_errors` 使用空目标与负预算。修复前两次事件均只返回通用错误码。增加在线历史断言后复现分页回执仍只有通用码。修复后实时事件、分页与完整记录分别显示正确原因，回执保留原错误码和失败状态。 |
| 调用标识复用 | `transcript_preserves_failures_when_a_model_reuses_a_call_id` 验证前一条失败不会被后一次成功覆盖。同一模型调用 ID 在旧实现中会导致第一条错误消失。 |
| 取消和超时 | `solaris_v0_12_tool_lifecycle_schedule_and_error_classification` 验证取消、超时与原有 SDK 详情不被其他错误替换。Pager 的 `failed_tool_calls_unwrap_errors_are_foldable_and_open_in_viewer` 包含 get_goal 错误正文、展开与详情查看器。 |

## 验证边界

Solaris 1.3 的注册工具在 `runtime/execution/dispatch/domain_exec.rs` 以错误码生成失败消息。当前修改保留 Grow 实时界面和在线读取仍可从现有调用缓存取得的说明。模型回执与离线检视沿用 SDK 的记录，未新建历史存储。未改动用户的既有会话。

## 回归

运行 `cargo test --locked --offline -p grow-runtime`，按单线程执行。沙箱内通过 121 项单元测试和 28 项端到端测试。5 项监听回环端口的测试在沙箱内报 Operation not permitted，单独获批复验通过 4 项单元测试和 1 项端到端测试。共通过 154 项。

用 `env -u NO_COLOR cargo test --locked --offline -p pager --lib -- --test-threads=1 --quiet` 验证最终变更，通过 6,647 项，忽略 7 项。使用内存终端和输入事件测试，未手动操作真实终端。对照 HEAD 检查修改过的 Rust 文件，未引入新的 rustfmt 差异。`git diff --check` 通过。
