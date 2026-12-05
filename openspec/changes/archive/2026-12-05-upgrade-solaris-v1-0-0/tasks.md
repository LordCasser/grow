# Tasks: upgrade-solaris-v1-0-0

- [x] 1. Verify `solaris-agent` `c8934120...v1.0.0` diff has zero `rust/src/` changes and create minimal `skip_specs: true` OpenSpec change
- [x] 2. Update `Cargo.toml` to `tag = "v1.0.0"`, refresh `Cargo.lock`, and update version references in `docs/` and `crates/grow-runtime/`
- [x] 3. Verify workspace compilation and targeted `grow-runtime` + `pager` tests (including `SOLARIS_CORE_VERSION` lockfile parsing) under Rust `1.93.1`
- [x] 4. Validate and archive OpenSpec change with full active + archived validation
