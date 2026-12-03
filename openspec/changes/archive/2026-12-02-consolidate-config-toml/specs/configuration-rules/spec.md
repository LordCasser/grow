## ADDED Requirements

### Requirement: Single `config.toml` authority across subsystems
Grow SHALL consolidate user and project configuration into `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml` under explicit subsystem tables (`[pager]`, `[sandbox.profiles.<name>]`, `[mcp_servers.<name>]`, `[lsp.servers.<name>]`, and `[hooks].disabled`) rather than loading separate `pager.toml`, `sandbox.toml`, `mcp.json`, `lsp.json`, or `disabled-hooks` files.

#### Scenario: User and project subsystems load from config.toml
- **WHEN** a user configures pager appearance under `[pager]`, custom sandbox profiles under `[sandbox.profiles.<name>]`, MCP servers under `[mcp_servers.<name>]`, LSP servers under `[lsp.servers.<name>]`, or disabled hooks under `[hooks].disabled` in `$GROW_HOME/config.toml` (and project-eligible tables in trusted `<cwd>/.grow/config.toml`)
- **THEN** each subsystem loads its settings directly from `config.toml` without consulting standalone `pager.toml`, `sandbox.toml`, `mcp.json`, `lsp.json`, or `disabled-hooks` files.

#### Scenario: Hook enable and disable persist atomically to `[hooks].disabled`
- **WHEN** a user disables or re-enables a hook at global scope
- **THEN** Grow atomically updates `[hooks].disabled` in `$GROW_HOME/config.toml` behind the cross-process config file lock without creating `$GROW_HOME/disabled-hooks`, and hook TOML parsing accepts `[hooks].disabled` alongside event hook tables.

### Requirement: Explicit per-key layering policy for trusted project config
Merging a trusted project `<cwd>/.grow/config.toml` over `$GROW_HOME/config.toml` SHALL enforce an explicit per-key layering policy that protects user-only security and terminal settings from project override.

#### Scenario: Trusted project cannot weaken user sandbox, trust, permission mode, or hook disable policy
- **WHEN** a trusted project `.grow/config.toml` specifies `[sandbox].profile`, `[sandbox].auto_allow_bash`, `[folder_trust]`, `[permissions].mode`, `[hooks].disabled`, or `[ui]`/`[pager]`/`[dashboard]`
- **THEN** Grow ignores those project-layer keys and retains the user `$GROW_HOME/config.toml` values.

#### Scenario: Trusted project cannot erase user permission deny rules
- **WHEN** user `$GROW_HOME/config.toml` defines `[permissions].deny = ["Bash(rm *)"]` and a trusted project `.grow/config.toml` defines `[permissions].deny = ["Bash(curl *)"]` (or `[]`)
- **THEN** the effective `[permissions].deny` list retains every user deny rule and unions any additional project deny rules.

### Requirement: Machine UI state persists exclusively in `$GROW_HOME/state/ui.json`
Ephemeral machine-written UI state (`slash_mru`, dashboard `grouping`/`pinned`/`reorder`, and dismissed `hints` including `project_picker_disabled` and worktree hint modes) SHALL be persisted atomically in `$GROW_HOME/state/ui.json` behind the cross-process file lock and SHALL NOT mutate `$GROW_HOME/config.toml` or create a standalone `slash-mru.json`.

#### Scenario: Dashboard and hint interactions never rewrite config.toml
- **WHEN** the user pins or reorders dashboard rows, runs slash commands, or updates worktree/project-picker hint state
- **THEN** Grow persists those changes to `$GROW_HOME/state/ui.json` without modifying `$GROW_HOME/config.toml`, while `[dashboard].enabled` continues to be read from `$GROW_HOME/config.toml`.
