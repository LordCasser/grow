# Plan Mode & Permissions

Grow can ask for approval before a tool call and plan before implementation.

## Permissions

When a tool call requires interactive approval, Grow pauses and asks:
allow once, always allow that kind of action, or deny.

File reads, searches, and recognized read-only commands (`ls`, `git status`,
`grep`, …) normally run without prompting. Explicit ask/deny rules and Hooks
still apply. Chained commands are checked piece by piece, so a safe first
segment does not approve a later destructive command.

Trust the session? `/permission always-approve` selects that policy directly;
`Ctrl+X`, then `P` opens the Permission picker.

## Plan mode

For bigger or more ambiguous tasks, use **plan mode**: Grow explores with
read-only tools, designs an approach, and presents a plan you approve *before*
mutating files. Allowing a command is not the same as approving the plan.

- **`Ctrl+X`, then `B`** opens the Behavior picker; select **Plan**.
- **`Ctrl+X`, then `P`** opens the independent Permission picker.
- **`/plan`** enters plan mode directly; `/plan <task>` plans that task in
  one step.

When the plan is ready: `a` approves, `c` comments on a specific line,
`s` requests changes — Grow iterates until you're happy, then implements.
Use `l` in the approval preview to keep the plan for later without approving;
reopen it with `/plan view` and press `r` to review.

A good habit: Plan to agree on the approach first, Orchestrator to coordinate
parallel subagents across worktrees, and Goal for autonomous multi-turn goals.

## Long-running commands

A build or test run hogging the turn? **`Ctrl+B`** sends it to the
background — Grow keeps working and notifies you when it finishes
(`Ctrl+G` opens the tasks pane).

*Go deeper: `/docs Plan Mode` or `/docs Permissions and Safety`*
