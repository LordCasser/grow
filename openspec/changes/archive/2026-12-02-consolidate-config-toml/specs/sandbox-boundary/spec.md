## ADDED Requirements

### Requirement: Custom sandbox profiles load from `config.toml` with additive project isolation
Custom sandbox profiles SHALL be declared under `[sandbox.profiles.<name>]` in `$GROW_HOME/config.toml` (global) and `<cwd>/.grow/config.toml` (project, additive-only). A project config SHALL NOT redefine any custom profile name already defined in `$GROW_HOME/config.toml` nor shadow built-in profile names, and standalone `sandbox.toml` files SHALL NOT be loaded.

#### Scenario: Global custom profile shadows same-named project profile
- **WHEN** both `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml` define `[sandbox.profiles.corp]` with different policies
- **THEN** `load_sandbox_config` keeps the global `[sandbox.profiles.corp]` definition and `sandbox_profile_conflicts` reports `"corp"`.

#### Scenario: Project may add a new custom profile name
- **WHEN** `<cwd>/.grow/config.toml` defines `[sandbox.profiles.repo_strict]` and `$GROW_HOME/config.toml` does not define `repo_strict`
- **THEN** `load_sandbox_config` includes `repo_strict` from `<cwd>/.grow/config.toml`.
