## Why

Grow 的实时投影只消费 Solaris 19 种 watch 事件中的 16 种。模型逐字输出和多个子代理同时工作时，每段未读文本都会占用缓冲队列的一项。Solaris 1.2.0 可以在 SDK 队列内按流合并文本，并在入队前过滤事件。

## What Changes

升级 crates.io 的 Solaris Rust SDK 到 1.2.0，在 Grow 的会话级实时订阅上启用文本合并和事件过滤，延续现有溢出重连与审批处理。

## Impact

影响 grow-runtime 实时投影、依赖锁定及开发者文档。会话沿用 Solaris Schema v7。
