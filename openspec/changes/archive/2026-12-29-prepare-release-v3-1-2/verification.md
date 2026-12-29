# Verification

- `cargo update -w`: 仅同步 `Cargo.lock` 中 21 个工作区 crate 版本（`3.1.1` -> `3.1.2`），零第三方依赖变动。
- `cargo clippy --locked --workspace --all-targets`: 36 个工作区 crate 全目标通过（0 errors）。
- `cargo test --locked -p grow-runtime --lib -- --test-threads=1`: **148 passed, 0 failed**
- `cargo test --locked -p grow-runtime --test e2e_runtime -- --test-threads=4`: **36 passed, 0 failed**
- `cargo test --locked -p agent --lib -- --test-threads=4`: **328 passed, 0 failed**
- `cargo test --locked -p hooks --lib -- --test-threads=4`: **231 passed, 0 failed**
- `cargo test --locked -p tools --lib skills:: -- --test-threads=4`: **118 passed, 0 failed**
- `cargo test --locked -p pager --lib -- --test-threads=4`: **6651 passed, 0 failed, 7 ignored**
- `cargo test --locked -p pager --test runtime_contract_e2e -- --test-threads=4`: **12 passed, 0 failed**
- `cargo test --locked -p pager --test settings_e2e -- --test-threads=4`: **236 passed, 0 failed**
- `cargo test --locked -p pager-minimal --lib -- --test-threads=4`: **107 passed, 0 failed**
- `cargo test --locked -p pager-render --lib -- --test-threads=4`: **1038 passed, 0 failed, 1 ignored**
- `cargo test --locked -p cli --bin grow -- --test-threads=4`: **2 passed, 0 failed**
- `cargo build --locked -p cli --bin grow && ./target/debug/grow --version`: `grow 3.1.2`
- `PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_cli_smoke.py --binary target/debug/grow`: 全部 7 项 CLI smoke 场景 PASS
- `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/tests`: **43 tests OK (skipped=1)**
