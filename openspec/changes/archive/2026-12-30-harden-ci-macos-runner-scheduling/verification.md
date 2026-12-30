# Verification: Harden CI macOS Runner Scheduling and Release Push Deduplication

## Commands Run

1. `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -v -s scripts/tests`
   - Result: `Ran 45 tests in 17.769s — OK (skipped=1)`（仅跳过需 aarch64 musl 容器的 OHOS `--smoke` 测试），包含新增的 `test_local_coordination_avoids_macos_arm64_release_pool_contention` 与 `test_release_push_guard_deduplicates_only_release_pushes_and_keeps_workflow_call_unconditional`。
2. `ruby -e 'require "yaml"; ARGV.each { |p| YAML.parse_file(p) }' .github/workflows/*.yml`
   - Result: 全部 GitHub Actions 工作流 YAML 解析通过（exit 0）。
3. `git diff --check`
   - Result: 无空白或冲突标记错误（exit 0）。
4. `openspec validate --all --strict --no-interactive`
   - Result: `Totals: 18 passed, 0 failed (18 items)`。
