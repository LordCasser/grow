# Verification

- `GROW_FOLDER_TRUST=1 cargo test --locked --offline -p grow-runtime --test e2e_runtime trusted_project_config_preserves_global_provider_and_web_fetch_boundaries -- --exact` passed. A persisted trust grant permits the project fetch size setting while preserving the user provider endpoint, credentials, and fetch network restrictions.
- `cargo test --locked --offline -p grow-runtime -- --test-threads=4` passed on macOS with 123 unit tests and 24 end-to-end tests.
- Reviewed the home-directory check before reading any workspace trust record. Runtime config and skill discovery both call `is_folder_trusted_in`.
- `openspec validate --all --strict --no-interactive` passed before archival.
