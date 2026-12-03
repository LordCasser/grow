## ADDED Requirements

### Requirement: Startup sandbox resolution fails closed on unreadable config or invalid profile
Session startup SHALL NOT silently fall back to sandbox profile `off` when loading `config.toml` fails or when a configured or CLI-requested sandbox profile name is invalid.

#### Scenario: Malformed config.toml prevents silent sandbox downgrade
- **WHEN** `$GROW_HOME/config.toml` (or a trusted project `.grow/config.toml`) contains invalid TOML syntax and the user launches a Grow session
- **THEN** Grow reports the configuration parse error to stderr and exits non-zero before launching the session rather than starting with sandboxing disabled.

#### Scenario: Invalid sandbox profile name fails closed
- **WHEN** `--sandbox` or `[sandbox].profile` specifies a syntactically invalid profile name
- **THEN** startup sandbox resolution returns an error and refuses to start rather than warning and defaulting to `off`.
