## ADDED Requirements

### Requirement: All config.toml mutations serialize across processes and preserve file privacy
Every production writer of `config.toml` (including runtime setting/MCP/skill toggles, CLI flag writers such as `--installer`, agent modal updates, dashboard persistence, and hint persistence) SHALL execute read-modify-write under a single cross-process advisory file lock, refuse to overwrite on any non-`NotFound` read error or TOML syntax error, flush file and directory metadata durably via atomic replacement, default newly created files to `0600` on Unix, and preserve existing Unix permissions without widening them.

#### Scenario: CLI flag writer encounters malformed config.toml
- **WHEN** `apply_config_writes` runs with `--installer` set and `$GROW_HOME/config.toml` contains invalid TOML syntax
- **THEN** the malformed file is left byte-for-byte untouched and is not overwritten with a `[cli]`-only document.

#### Scenario: Existing 0600 config.toml updated by any writer
- **WHEN** a `0600` `config.toml` is mutated by runtime toggles, agent modal, dashboard persistence, or CLI flag writers
- **THEN** the replaced file retains `0600` permissions and preserves all unrelated tables and comments.

#### Scenario: Concurrent multi-process config.toml updates do not lose writes
- **WHEN** two threads or processes concurrently update distinct keys in the same `config.toml`
- **THEN** the cross-process lock serializes their read-modify-write transactions so both updates are present in the final file.
