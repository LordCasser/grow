## ADDED Requirements

### Requirement: Runtime startup reads the persisted user Folder Trust decision
Runtime project configuration and skill discovery SHALL use the same user `$GROW_HOME/trust.toml` and filesystem identity checks as startup trust grants. A workspace extension directory SHALL NOT serve as the user trust store for that workspace.

#### Scenario: A persisted startup grant authorizes eligible project settings
- **WHEN** Folder Trust is enabled and a startup grant records the current workspace identity in the user trust store
- **THEN** runtime configuration and skill discovery recognize the grant and apply eligible project settings under the existing layering policy.

#### Scenario: The workspace extension directory cannot authorize itself
- **WHEN** Folder Trust is enabled and the runtime home resolves to the workspace `.grow` directory
- **THEN** the runtime does not treat that workspace directory as a user trust authority.
