## ADDED Requirements

### Requirement: Goal availability, minimal-mode Goal projection, and session lifecycle hygiene
Grow SHALL enable `BehaviorId::Goal` and `/goal` before a runtime `BehaviorAvailability` projection arrives (including on welcome tabs, unbound `/new` views, and `/dashboard`) whenever `GROW_GOAL` is enabled (default `true`), and defer to the session's authoritative `BehaviorAvailability` once projected. Minimal mode SHALL display the session's persisted `GoalState` status and objective summary in its prompt info bar even when the active Behavior switches away from `Goal`. Rebinding an agent view to a different session ID or unbinding it SHALL clear stale `goal_state`, `behavior_availability`, Goal overlays, and `TodoPane` items. Rewinding conversation history SHALL clamp any `GoalState` usage baseline that exceeds the rewound session's cumulative token totals so subsequent Goal token accounting remains monotonic and accurate.

#### Scenario: Welcome screen and Dashboard allow Goal selection before session binding
- **WHEN** `GROW_GOAL` is unset or `true` and the user invokes `/behavior goal`, `/goal`, or cycles Behaviors on an unbound `AgentView` or `/dashboard`
- **THEN** `BehaviorId::Goal` is treated as supported without requiring a legacy `"goal"` entry in `available_commands`, whereas `GROW_GOAL=0` disables pre-session `Goal` selection.

#### Scenario: Minimal mode displays Goal status across Behaviors
- **WHEN** a session holds an active, paused, blocked, or budget-limited `GoalState` and the active Behavior is `Goal`, `Normal`, or `Orchestrator`
- **THEN** `pager-minimal`'s prompt info bar renders the Goal status (and objective summary) alongside the active Behavior while keeping `"goal"` visible.

#### Scenario: Rebinding or unbinding clears prior session Goal and TaskBoard state
- **WHEN** an `AgentView` with an active `GoalState`, `BehaviorAvailability`, Goal detail/interrupt state, and `TodoPane` entries binds to a new session ID or unbinds
- **THEN** those prior-session fields reset immediately before any new session snapshot arrives.

#### Scenario: Conversation rewind clamps Goal token baseline
- **WHEN** a session sets a `Goal` after accumulating conversation tokens and then rewinds conversation history to an earlier checkpoint with lower cumulative tokens
- **THEN** the persisted `GoalState` clamps its `baseline_usage` and `baseline_tokens` down to the rewound cumulative usage and updates `tokens_used` without negative wraparound or suppressed post-rewind token counting.

## MODIFIED Requirements

### Requirement: Visible code fence labels occupy their own line
Pager 的 Markdown 渲染器 SHALL 将可见的围栏语言标签按原始起始围栏行的标签字节区间显示在其自己的行，正文行范围仅包含代码；当闭合的 `mermaid` 围栏成功渲染为内联图形时，渲染器 SHALL 隐藏起始 `mermaid` 标签行，不在图形上方残留多余标签文本。

#### Scenario: 带语言标签的单行命令
- **WHEN** 在实时输出或回放中渲染带 `bash` 标签或含转义/HTML 实体 info 标签（如 `c&#43;&#43;`）的代码块
- **THEN** 原始标签与代码正文分别占独立行，正文行范围和代码内容均不包含标签。

#### Scenario: 隐藏或省略语言标签及内联 Mermaid 图形
- **WHEN** 当前样式隐藏语言标签、围栏没有标签，或闭合的 `mermaid` 围栏已渲染为内联图形
- **THEN** 正文或内联图形之前不产生额外的标签行；尚未闭合或回退为源码显示的 `mermaid` 代码块仍按普通代码块保留可见标签行。
