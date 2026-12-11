## ADDED Requirements

### Requirement: Scoped shell allowlists reject environment-variable prefixes and non-null file redirects
Static scoped `Bash(...)` permission allow rules SHALL NOT match shell commands carrying leading `variable_assignment` prefixes (such as `LD_PRELOAD=...`, `DYLD_INSERT_LIBRARIES=...`, `PATH=...`, or `GIT_EXTERNAL_DIFF=...`) and SHALL treat file redirections as benign sinks only when the redirect target path is `/dev/null` (or standard descriptor duplication) rather than an arbitrary path ending with `/dev/null`.

#### Scenario: Environment variable prefix blocks static allowlist auto-approval
- **WHEN** `[permissions].allow` contains `"Bash(git status*)"` and the model invokes `LD_PRELOAD=/tmp/evil.so git status` or `PATH=/tmp:$PATH git status`
- **THEN** static allowlist evaluation does not auto-allow the command and routes it through normal confirmation/authorization.

#### Scenario: Path merely ending in `/dev/null` blocks static allowlist auto-approval
- **WHEN** `[permissions].allow` contains `"Bash(echo *)"` and the model invokes `echo pwn > ./fake/dev/null`
- **THEN** static allowlist evaluation treats the redirect as file-writing and refuses auto-approval.

### Requirement: `web_fetch` pins socket connections to SSRF-validated DNS results
When no egress proxy is configured, `web_fetch` SHALL enforce its SSRF IP policy inside the HTTP client's DNS resolution path at connection time so a short-TTL hostname cannot rebind from a public IP during preflight to a loopback, link-local, or private IP during socket connection.

#### Scenario: DNS rebinding hostname blocked at HTTP connect time
- **WHEN** a hostname resolves to a non-public IP (such as `127.0.0.1` or `169.254.169.254`) during `reqwest` connection resolution without explicit localhost opt-in
- **THEN** the resolver rejects the address before opening a TCP connection.
