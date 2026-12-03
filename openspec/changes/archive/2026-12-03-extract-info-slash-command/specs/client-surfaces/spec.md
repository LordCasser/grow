# client-surfaces Specification Delta

## MODIFIED Requirements

### Requirement: Converged Grow v3 slash command catalog eliminates v2 leftovers and duplicate entry points
The Pager builtin slash command catalog SHALL remove retired v2 commands and memory entry points (`/release-notes`, `/remember`, `/memory`, `/flush`, `/dream`, `/share`, `/announcements`) and converge overlapping entry points into orthogonal namespaces: `/permission`, `/behavior`, `/plan [view|<prompt>]`, `/goal`, `/workflow`, `/resume [query|--prompts]`, `/usage [context]`, `/info`, `/extensions [mcps|skills|hooks]`, `/help [shortcuts]`, `/dashboard` (renamed from `/agents`), and `/settings` (absorbing `/compact-mode`, `/timestamps`, `/vim-mode`).

#### Scenario: Converged commands route sub-arguments to their unified targets
- **WHEN** a user invokes `/usage context`, `/info`, `/plan view`, `/help shortcuts`, `/extensions mcps`, `/extensions skills`, `/extensions hooks`, `/resume --prompts`, `/resume <query>`, or `/workflow open`
- **THEN** each command dispatches the corresponding modal tab, preview, search, or workspace action with argument completion, while retired duplicate top-level commands (`/ask`, `/always-approve`, `/auto`, `/normal`, `/clarify`, `/workflows`, `/workflow-run`, `/history`, `/context`, `/session-info`, `/mcps`, `/skills`, `/hooks`, `/compact-mode`, `/timestamps`, `/vim-mode`, `/shortcuts`, `/view-plan`, `/agents`, `/release-notes`, `/remember`) and the removed `/usage info` sub-argument are no longer registered or accepted.

#### Scenario: Extensions modal stays accessible independently of legacy plugin flags
- **WHEN** a user invokes `/extensions` (including `mcps` or `skills`)
- **THEN** the Extensions modal opens without being silently swallowed by legacy `disable_plugins` gating.
