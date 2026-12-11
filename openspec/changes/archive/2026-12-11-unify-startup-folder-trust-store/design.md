## Design

Use `$GROW_HOME/trust.toml` and the existing workspace identity verification in `is_folder_trusted_in`. Preserve the user-home boundary when the supplied config root coincides with the workspace `.grow` directory. Keep the persisted schema and trust-writing paths unchanged.
