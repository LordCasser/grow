# Verification: Prepare Grow v3.1.3 Release

## Version & Lockfile Sync

- `Cargo.toml` `[workspace.package].version` 更新为 `3.1.3`。
- `cargo update -w` 仅将 `Cargo.lock` 中 21 个工作区 crate 从 `3.1.2` 更新至 `3.1.3`（`21 -version = "3.1.2"` / `21 +version = "3.1.3"`，零第三方依赖变动）。

## Locked Regression Suite

1. `cargo clippy --locked --workspace --all-targets` — exit 0
2. `cargo test --locked -p grow-runtime --lib -- --test-threads=1` — `149 passed; 0 failed; 0 ignored`
3. `cargo test --locked -p grow-runtime --test e2e_runtime -- --test-threads=4` — `36 passed; 0 failed; 0 ignored`
4. `cargo test --locked -p agent --lib -- --test-threads=4` — `328 passed; 0 failed; 0 ignored`
5. `cargo test --locked -p hooks --lib -- --test-threads=4` — `231 passed; 0 failed; 0 ignored`
6. `cargo test --locked -p tools --lib skills:: -- --test-threads=4` — `118 passed; 0 failed; 0 ignored`
7. `cargo test --locked -p pager --lib -- --test-threads=4` — `6651 passed; 0 failed; 7 ignored`
8. `cargo test --locked -p pager --test runtime_contract_e2e -- --test-threads=4` — `13 passed; 0 failed; 0 ignored`
9. `cargo test --locked -p pager --test settings_e2e -- --test-threads=4` — `236 passed; 0 failed; 0 ignored`
10. `cargo test --locked -p pager-minimal --lib -- --test-threads=4` — `108 passed; 0 failed; 0 ignored`
11. `cargo test --locked -p pager-render --lib -- --test-threads=4` — `1038 passed; 0 failed; 1 ignored`
12. `cargo test --locked -p cli --bin grow -- --test-threads=4` — `2 passed; 0 failed; 0 ignored`
13. `cargo build --locked -p cli --bin grow && ./target/debug/grow --version` — `grow 3.1.3 (9a30b03cb) [alpha]`
14. `PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_cli_smoke.py --binary target/debug/grow` — 7/7 PASS
15. `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/tests` — `Ran 45 tests in 17.402s — OK (skipped=1)`
16. `openspec validate --all --strict --no-interactive` — `Totals: 18 passed, 0 failed (18 items)`
