# 验证记录

- **实时 `WatchStream` `recall_context` `MessageSlice` 结构化输出提取**：
  - `grow-runtime` 单元测试 `extract_solaris_tool_io_parses_prepared_raw_arguments_and_receipt_json` 确认 `ToolFact` 信封（含 `callRef` + `turnId`/`dispatchStarted`/`conversationId`）仍返回 `None`，而携带被切片消息 `callRef` 的 `recall_context` `message_slice` 工具消息切片与 `oversized: true` 参数切片均完整保留结构化 JSON 输出并投影为 `"2.0 KB–6.0 KB / 12.0 KB"` 与 `"Oversized arguments"`。
  - `grow-runtime` E2E 测试 `e2e_solaris_v2_0_1_compaction_unit_spine_three_mode_recall_and_hot_reload` 在真实 Solaris `2.0.1` 运行时下对 `role: "tool"`（带真实 `callRef`）与 `role: "assistant"` 消息执行 `MessageSlice`，验证实时 `RuntimeEvent::ToolCallState.raw_output` 保留结构化对象且字节进度投影准确。
  - `pager` 单元测试 `recall_slice_done` / `recall_arg_slice` 已补齐真实 `callRef` 字段并全部通过。
- **跨平台欢迎页延迟粘贴探测测试**：
  - `welcome_submission_waits_for_paste_probe` 改用三端通用的 `Ctrl+V`（`handle_paste_key_deferred`）路径，验证 `snapshot_unavailable()` 挂起提交并在 `ClipboardAttachmentProbed(NoRaster)` 完成后补齐 `"hello"` 并打开目录选择器；macOS/Windows 下同时保留 `welcome_bracketed_paste_submission_waits_for_paste_probe`。
- **全量回归与契约校验结果**：
  - `cargo test --locked -p grow-runtime --lib -- --test-threads=1`：135 passed, 0 failed。
  - `cargo test --locked -p grow-runtime --test e2e_runtime -- --test-threads=4`：30 passed, 0 failed。
  - `cargo test --locked -p pager --lib -- --test-threads=4`：6,657 passed, 0 failed, 7 ignored。
  - `cargo test --locked -p pager --test settings_e2e -- --test-threads=4`：236 passed, 0 failed。
  - `cargo test --locked -p pager-minimal --lib -- --test-threads=4`：107 passed, 0 failed。
  - `cargo test --locked -p pager-render --lib -- --test-threads=4`：1,037 passed, 0 failed, 1 ignored。
  - `cargo test --locked -p cli --bin grow -- --test-threads=4`：2 passed, 0 failed。
  - `cargo build --locked -p cli --bin grow`、`./target/debug/grow --version`、`python3 scripts/test_cli_smoke.py --binary target/debug/grow`（7/7 PASS）、`python3 -m unittest discover -s scripts/tests`（43 tests OK, 1 skipped）全部通过。
