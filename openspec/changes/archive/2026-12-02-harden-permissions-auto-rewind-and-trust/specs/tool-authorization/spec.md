## ADDED Requirements

### Requirement: Compound shell commands, non-bypassable approvals, and Auto classifier safety boundaries
Scoped shell `allow` rules SHALL parse compound commands via tree-sitter and SHALL allow a command only when it decomposes into plain word-only segments without output redirections or substitutions and every segment matches an `allow` rule; `deny` rules, `ask` rules, and command-argument hazards SHALL match any segment and fail closed. Explicit `rules.ask` matches and command-argument hazards (`rg --pre`, `rg --hostname-bin`, `git -c` execution overrides, `find -exec`) SHALL be marked `non_bypassable` so `AlwaysApprove` and `allow_all_edits_in_session` cannot auto-approve them. Subagent approval prompts SHALL NOT offer or apply root session permission escalations. Auto-mode classifier prompts SHALL truncate arguments on valid UTF-8 character boundaries, enforce a bounded probe timeout, recheck permission-mode downgrade epochs before honoring `Allow`, and restrict shell fast-paths to strictly side-effect-free queries. `worktree_land(apply)` SHALL reject tracked or untracked paths targeting `.grow/`/`.git/` protected paths or escaping symlinks.

#### Scenario: Compound shell command does not bypass scoped allow wildcard
- **WHEN** `permissions.allow` contains `Bash(echo *)` and the model invokes `echo SAFE && touch PWNED`
- **THEN** static evaluation does not auto-allow the command because the second segment `touch PWNED` is not allowed

#### Scenario: AlwaysApprove cannot bypass explicit ask rules or command hazards
- **WHEN** the session is in `AlwaysApprove` mode and the model invokes a command matching `permissions.ask` or containing `rg --hostname-bin=...`
- **THEN** the runtime marks the approval `non_bypassable = true` and Pager presents the interactive approval prompt rather than auto-approving

#### Scenario: Auto classifier handles large multi-byte UTF-8 arguments and mode downgrades safely
- **WHEN** `Auto` mode evaluates a tool call with >4,000 bytes of multi-byte UTF-8 arguments, or the user downgrades from `Auto` to `Ask` while the classifier probe is in flight
- **THEN** prompt construction truncates safely on a UTF-8 char boundary without panicking, probe waits are bounded by timeout, and a stale `Allow` after downgrade falls back to interactive approval

#### Scenario: Worktree landing rejects protected .grow paths and escaping symlinks
- **WHEN** an isolated child worktree modifies `.grow/hooks/evil.json` or creates a symlink pointing outside the workspace root and `worktree_land(apply)` is called
- **THEN** landing fails before mutating the target checkout
