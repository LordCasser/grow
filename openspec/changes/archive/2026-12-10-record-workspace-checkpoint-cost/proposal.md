## Why

Grow 3.0.5 在用户主目录并行派发两条只读 shell 查询时，工作区快照仍在两条命令的执行路径上。将现场证据与待决定的回退范围登记到 backlog，供后续独立处理。

## What Changes

只更新工程债务记录。现有 `/rewind` 行为契约继续适用，因此使用 `skip_specs: true`。
