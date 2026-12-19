# Slash Commands

Type `/` on an empty prompt and a searchable dropdown of commands appears.
A few worth knowing on day one:

| Command | What it does |
|---------|--------------|
| `/help` | Browse every command and keyboard shortcut |
| `/model` | Switch models or reasoning effort |
| `/resume` | Pick up a previous session where you left off |
| `/new` | Start a fresh session |
| `/compact` | Compress a long conversation to free up context |
| `/btw` | Send Grow an aside *without* interrupting its current task |
| `/rewind` | Rewind conversation history to an earlier prompt |
| `/docs` | Full How-to Guides, in the TUI or on the web |
| `/feedback` | Open a new Grow issue in your browser |

Two of those deserve a second look:

- **`/compact`** takes an optional hint: `/compact keep the auth details`.
  Check context usage anytime with `/usage context` — Grow also auto-compacts
  when the window fills up.
- **`/rewind`** branches the conversation timeline back to an earlier prompt
  while leaving workspace files on disk untouched.

## The command palette

Press **`Ctrl+P`** (or `?` from the scrollback) to open the command palette —
one searchable list of every command and skill. Use `/help shortcuts` to open
the full shortcuts cheatsheet.

You don't need to memorize anything: `/` and `Ctrl+P` will always show you
what's available.

*Go deeper: `/docs Slash Commands`*
