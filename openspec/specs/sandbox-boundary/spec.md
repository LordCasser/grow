# sandbox-boundary Specification

## Purpose
定义进程隔离、子进程网络与 Hook 写保护的边界。明确执行依赖 enforce feature 和平台能力，并记录需要保护时的拒绝继续行为；这里不把所有平台的实现描述为等价隔离保证。

## Requirements

### Requirement: Process and child boundary
启用 enforce 且平台支持时，Sandbox SHALL 在启动阶段校验并安装子进程沙箱策略，对所有派生的子进程（`bash`、命令型 Hooks、stdio MCP 服务器与 stdio LSP 服务器）按各自 `effective_cwd` 动态施加 OS 内核隔离；子进程对 `$GROW_HOME` SHALL 保持内核级只读（仅在 `effective_cwd` 为 `$GROW_HOME/state/worktrees/sessions/` 下分配的工作树时单独放行该工作树写权限，并自动放行其链接仓库的 `git-common-dir`），宿主进程保留自身状态与 LLM 网络访问能力。

#### Scenario: 启动隔离会话
- **WHEN** 进程选择需执行的 sandbox profile
- **THEN** 校验并安装子进程沙箱策略并作用于所有派生子进程；宿主保留 LLM 网络访问，子进程网络按 profile 策略隔离；未启用 enforce 的构建不承诺内核隔离。

#### Scenario: 启动子进程沙箱策略并阻断子进程改写 GROW_HOME
- **WHEN** 进程以非 `off` 的 enforcing sandbox profile 启动并执行 `bash`、Hook、MCP 或 LSP 子进程
- **THEN** 子进程可读取 `$GROW_HOME` 与写入当前会话 `effective_cwd`（含链接 worktree 及其 `git-common-dir`）与临时目录，但任何向 `$GROW_HOME/config.toml`、`$GROW_HOME/trust.toml`、`$GROW_HOME/bin/` 或 `$GROW_HOME/state/sessions/` 的写入均被操作系统内核拒绝；受限 profile（`read-only` / `strict` / `restrict_network = true`）同时在子进程侧阻断网络访问。

#### Scenario: 宿主进程保留状态写入与多工作区动态切换能力
- **WHEN** 宿主进程在已启用沙箱策略下创建/切换不同工作区会话或派发位于 `state/worktrees/sessions/<id>` 的子代理
- **THEN** 宿主仍可写入 `$GROW_HOME/state/` 与 `$GROW_HOME/logs/`，每个子进程按各自 `effective_cwd` 动态获得对应工作区（或专属工作树）写权限而互不越界。

### Requirement: Hook write protection
需要直接 Hook 写保护的 profile SHALL 在无法应用该保护时拒绝继续。

#### Scenario: 保护无法建立
- **WHEN** 选择需要 hook write deny 的非 devbox enforcing profile
- **THEN** 宿主必须确认保护已执行；requires_hook_write_deny 对 Off 和 Devbox 返回 false。

证据：`crates/codegen/sandbox/src/lib.rs` — `requires_hook_write_deny`。

### Requirement: Restricted Linux children admit only owned descriptors at exec

When a known Linux child launch applies the sandbox child-network filter, it SHALL mark every descriptor above standard error close-on-exec before installing the filter. The launch SHALL fail if the close-on-exec boundary cannot be established. Only Grow-owned shell-state pipes explicitly mapped by that launch MAY survive exec as non-standard descriptors; standard input, output, and error retain their configured ownership.

#### Scenario: Pre-connected TCP or UDP socket inherited from Grow

- **WHEN** Grow holds a connected TCP or UDP socket without close-on-exec and launches a network-restricted child
- **THEN** the execed child cannot send over that descriptor, including with ordinary file-writing syscalls.

#### Scenario: Shell-state pipe mappings

- **WHEN** a restricted static or persistent shell launch maps Grow-created state pipes to fd 3 or fd 3 and fd 4
- **THEN** those mapped pipes remain usable after exec while every other non-standard descriptor is closed.

#### Scenario: Descriptor admission unavailable

- **WHEN** the kernel rejects the close-on-exec range operation or an expected state pipe is absent
- **THEN** child spawn fails before exec and the network filter does not silently provide a weaker guarantee.

### Requirement: Startup sandbox resolution fails closed on unreadable config or invalid profile
Session startup SHALL NOT silently fall back to sandbox profile `off` when loading `config.toml` fails or when a configured or CLI-requested sandbox profile name is invalid.

#### Scenario: Malformed config.toml prevents silent sandbox downgrade
- **WHEN** `$GROW_HOME/config.toml` (or a trusted project `.grow/config.toml`) contains invalid TOML syntax and the user launches a Grow session
- **THEN** Grow reports the configuration parse error to stderr and exits non-zero before launching the session rather than starting with sandboxing disabled.

#### Scenario: Invalid sandbox profile name fails closed
- **WHEN** `--sandbox` or `[sandbox].profile` specifies a syntactically invalid profile name
- **THEN** startup sandbox resolution returns an error and refuses to start rather than warning and defaulting to `off`.

### Requirement: Custom sandbox profiles load from `config.toml` with additive project isolation
Custom sandbox profiles SHALL be declared under `[sandbox.profiles.<name>]` in `$GROW_HOME/config.toml` (global) and `<cwd>/.grow/config.toml` (project, additive-only). A project config SHALL NOT redefine any custom profile name already defined in `$GROW_HOME/config.toml` nor shadow built-in profile names, and standalone `sandbox.toml` files SHALL NOT be loaded.

#### Scenario: Global custom profile shadows same-named project profile
- **WHEN** both `$GROW_HOME/config.toml` and `<cwd>/.grow/config.toml` define `[sandbox.profiles.corp]` with different policies
- **THEN** `load_sandbox_config` keeps the global `[sandbox.profiles.corp]` definition and `sandbox_profile_conflicts` reports `"corp"`.

#### Scenario: Project may add a new custom profile name
- **WHEN** `<cwd>/.grow/config.toml` defines `[sandbox.profiles.repo_strict]` and `$GROW_HOME/config.toml` does not define `repo_strict`
- **THEN** `load_sandbox_config` includes `repo_strict` from `<cwd>/.grow/config.toml`.

### Requirement: Subprocess sandbox gates project profiles on trust and write-denies `.grow` and hook directories
Subprocess sandbox profile loading SHALL ignore `<workspace>/.grow/config.toml` `[sandbox.profiles]` unless the workspace is trusted and SHALL prevent project profiles from shadowing built-in names. For sandboxed subprocesses using profiles other than `devbox` and custom profiles based on it, the kernel policy (macOS Seatbelt and Linux `bwrap`) SHALL deny writes to `<workspace>/.grow`, `<workspace>/.git/hooks` (and resolved git `commondir`/`gitdir` `hooks` directories), and configured global hook sources. macOS Seatbelt SHALL scope `signal` emission to `(target same-sandbox)`.

#### Scenario: Sandboxed shell command cannot write `.grow` or `.git/hooks` inside workspace
- **WHEN** a child command runs under the `workspace` subprocess sandbox profile inside a repository
- **THEN** writes to normal workspace source files succeed while writes to `<workspace>/.grow/config.toml`, `<workspace>/.grow/hooks/`, and `<workspace>/.git/hooks/` are denied by the OS kernel sandbox.
