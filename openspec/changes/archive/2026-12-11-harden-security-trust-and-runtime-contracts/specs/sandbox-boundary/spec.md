## ADDED Requirements

### Requirement: Subprocess sandbox gates project profiles on trust and write-denies `.grow` and hook directories
Subprocess sandbox profile loading SHALL ignore `<workspace>/.grow/config.toml` `[sandbox.profiles]` unless the workspace is trusted and SHALL prevent project profiles from shadowing built-in names. For sandboxed subprocesses using profiles other than `devbox` and custom profiles based on it, the kernel policy (macOS Seatbelt and Linux `bwrap`) SHALL deny writes to `<workspace>/.grow`, `<workspace>/.git/hooks` (and resolved git `commondir`/`gitdir` `hooks` directories), and configured global hook sources. macOS Seatbelt SHALL scope `signal` emission to `(target same-sandbox)`.

#### Scenario: Sandboxed shell command cannot write `.grow` or `.git/hooks` inside workspace
- **WHEN** a child command runs under the `workspace` subprocess sandbox profile inside a repository
- **THEN** writes to normal workspace source files succeed while writes to `<workspace>/.grow/config.toml`, `<workspace>/.grow/hooks/`, and `<workspace>/.git/hooks/` are denied by the OS kernel sandbox.
