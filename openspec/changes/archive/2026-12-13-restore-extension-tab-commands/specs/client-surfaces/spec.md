## MODIFIED Requirements

### Requirement: Converged Grow v3 slash command catalog eliminates v2 leftovers and duplicate entry points
The Pager builtin slash command catalog SHALL remove retired v2 commands, workflow entry points, and memory entry points (`/release-notes`, `/remember`, `/memory`, `/flush`, `/dream`, `/share`, `/announcements`, `/workflow`, `/workflows`, `/workflow-run`) and converge overlapping entry points into orthogonal namespaces including `/permission`, `/behavior`, `/plan [view|<prompt>]`, `/goal`, `/resume [query|--prompts]`, `/usage [context]`, `/info`, `/extensions [mcps|skills|hooks]`, `/help [shortcuts]`, `/dashboard` (renamed from `/agents`), and `/settings` (absorbing `/compact-mode`, `/timestamps`, `/vim-mode`). Pager SHALL also expose `/mcps`, `/skills` and `/hooks` as direct commands for the corresponding Extensions tabs.

#### Scenario: Converged commands route sub-arguments to their unified targets
- **WHEN** a user invokes `/usage context`, `/info`, `/plan view`, `/help shortcuts`, `/extensions mcps`, `/extensions skills`, `/extensions hooks`, `/resume --prompts`, or `/resume <query>`
- **THEN** each command dispatches the corresponding modal tab, preview, search, or workspace action with argument completion, while retired duplicate or removed top-level commands (`/ask`, `/always-approve`, `/auto`, `/normal`, `/clarify`, `/workflow`, `/workflows`, `/workflow-run`, `/history`, `/context`, `/session-info`, `/compact-mode`, `/timestamps`, `/vim-mode`, `/shortcuts`, `/view-plan`, `/agents`, `/release-notes`, `/remember`) and the removed `/usage info` sub-argument are no longer registered or accepted.

#### Scenario: Extensions modal stays accessible independently of legacy plugin flags
- **WHEN** a user invokes `/extensions` (including `mcps` or `skills`)
- **THEN** the Extensions modal opens without being silently swallowed by legacy `disable_plugins` gating.

#### Scenario: Open a specific Extensions tab directly
- **WHEN** a user completes and runs `/mcps`, `/skills` or `/hooks` in fullscreen, inline or minimal mode
- **THEN** the menu offers the builtin and execution opens the same tab as the corresponding `/extensions` argument without starting a model turn.

#### Scenario: A local Skill shares a tab command name
- **WHEN** the command catalog refreshes with a local Skill named `skills`
- **THEN** `/skills` still opens the Skills tab and the Skill remains available as `/local:skills`.
