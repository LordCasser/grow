## Why

Grow 已升级至 `solaris-agent` 1.5.0 并在 `solaris-runtime-host` 规格中记录新能力，但 `model-sampling` 主规范仍将链接版本写为 `1.3.0` / `v0.15.0` 及旧子包版本，开发者文档也仍标为 `v1.3.0`。

## What Changes

- 修订 `model-sampling` 主规范中的两处 Solaris SDK 版本引用为 `>= 1.5.0`（保留既有场景与行为约束）。
- 将 `docs/development.md`、`crates/grow-runtime/README.md`、`crates/grow-runtime/src/lib.rs`、`docs/architecture/{README.md,dependency-workarounds.md}` 的 Solaris 版本引用同步至 `v1.5.0`。

## Impact

仅更新规范与文档中的版本引用，不改变运行时行为。
