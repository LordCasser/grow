# Bringing existing project context

Grow deliberately uses one canonical configuration model. Existing material can be migrated explicitly instead of being scanned through a second runtime path.

## Canonical destinations

- **Directory instructions:** `AGENTS.md`
- **Rule collections:** `.grow/rules/*.md`
- **Skills:** `.grow/skills/<name>/SKILL.md` (user-invocable skills also appear in `/`)
- **MCP servers:** `[mcp_servers.<name>]` in `~/.grow/config.toml` or project `.grow/config.toml`
- **Hooks:** `$GROW_HOME/hooks/*.json`, project `.grow/hooks/*.json`, or `[hooks]` in `config.toml`
- **Permission rules:** `[permissions]` in `~/.grow/config.toml` or project `.grow/config.toml`
- **Agent roles:** `.grow/agents/**/*.md`

Copy the source content once, translate it to the canonical schema, then remove the old source from the Grow workflow. There is no background vendor-directory scan or import marker.

Use `/extensions` (or `/skills`, `/mcps`, `/hooks`) and `/config-agents` inside a session—or `grow mcp doctor` from the CLI—to verify the exact extensions active in your workspace.

Other useful surfaces: `/btw` asks a side question without interrupting the current task, `/rewind` rewinds the conversation timeline to an earlier prompt (leaving workspace files untouched), and `/trajectory` inspects the durable session journal.

*Go deeper: `/docs Project Rules (AGENTS.md)`, `/docs Skills`, or `/docs MCP Servers`*
