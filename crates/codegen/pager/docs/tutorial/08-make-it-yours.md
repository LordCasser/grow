# Make It Yours

## The easiest way: just ask

Grow knows its own capabilities and can configure itself. Try:

- *"add the Postgres MCP server for our staging db"*
- *"switch to a light theme"*
- *"write an AGENTS.md for this repo"*

If you'd rather drive, everything below has a command too.

## Teach Grow your project: AGENTS.md

Drop an `AGENTS.md` file in your repo root with build commands, conventions,
and gotchas. Grow reads it automatically in every session — it's the single
highest-leverage customization:

```markdown
# My Project
- Run tests with `pnpm test`
- Never edit files under generated/
```

## Appearance, keys, and extensions

- **`/theme`** — color themes (or `auto` to follow your OS); **`/settings`**
  (or `F2`) for compact mode, timestamps, Vim scrollback navigation, and more.
- **Skills** (`/skills` or `/extensions skills`) — reusable prompt packages in
  `skills/<name>/SKILL.md`; user-invocable skills become `/` commands.
- **MCP servers & hooks** (`/mcps`, `/hooks`, or `/extensions`) — inspect and
  toggle external tool servers and lifecycle hooks per session or in `config.toml`.

Start with `AGENTS.md` and a theme; add skills, MCP servers, and hooks as needed.

*Go deeper: `/docs Project Rules (AGENTS.md)`, `/docs Skills`, or `/docs MCP Servers`*
