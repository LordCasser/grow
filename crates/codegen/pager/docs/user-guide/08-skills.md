# Skills

Skills are reusable prompt packages that extend Grow with task-specific instructions. They let you capture a repeatable procedure once, instead of re-explaining it each session.

---

## What Are Skills?

A skill is a directory that contains a `SKILL.md` file. Its markdown body tells Grow how to handle a specific type of task: step-by-step instructions, conventions, and tool-usage patterns.

Use a skill for a repeatable procedure that's too specific for AGENTS.md but too long to retype. Grow activates a skill only when it applies to your current task.

---

## Skill Locations

Grow discovers skills from these directories, in priority order:

| Location | Scope | Priority | Notes |
|----------|-------|----------|-------|
| `./.grow/skills/<name>/SKILL.md` | Local (CWD) | Highest | Current directory skills (requires folder trust) |
| `<repo_root>/.grow/skills/<name>/SKILL.md` | Repo | Medium | Shared across the repository (requires folder trust) |
| `~/.grow/skills/<name>/SKILL.md` | User | Lowest | Personal skills for all projects |

Grow deduplicates skills by name -- a higher-priority location overrides a lower one. Project discovery walks every directory between your working directory and the repo root once the workspace is trusted.

Skill discovery does **not** use `.gitignore`. To hide a skill, use `[skills] ignore` in `config.toml`.

### Additional Skill Directories

Add directories, exclude paths, or disable individual skills via `[skills]` in `~/.grow/config.toml`:

```toml
[skills]
paths = ["~/my-team-skills"]          # Additional directories to scan
ignore = ["~/my-team-skills/wip"]     # Paths to exclude (hidden entirely)
disabled = ["wip-skill"]              # Skill names to keep listed but inactive
```

Each entry in `paths` is a `SKILL.md` file or a directory that Grow walks recursively. `ignore` hides a skill completely; `disabled` keeps it in the list but excludes it from the system prompt and from invocation. `paths` and `ignore` take filesystem paths and support `~` expansion; `disabled` takes skill names.

---

## Creating a Skill

### Directory Structure

Each skill lives in its own directory with a `SKILL.md` file:

```
~/.grow/skills/
  commit/
    SKILL.md
  review-pr/
    SKILL.md
  deploy/
    SKILL.md
```

### SKILL.md Format

A skill file has YAML frontmatter followed by markdown instructions:

```markdown
---
name: commit
description: Create well-formatted git commits following conventional commit standards. Use when the user wants to commit changes or asks for /commit.
---

# Git Commit Skill

Review staged changes and create a commit with a clear, conventional message.

## Steps

1. Run `git diff --staged` to see changes
2. Summarize what changed and why
3. Create commit message following conventional commits format
4. Run `git commit -m "..."` with the message
```

### Core Frontmatter Fields

| Field | Description |
|-------|-------------|
| `name` | Skill identifier. Use lowercase letters, digits, and hyphens, up to 64 characters. Grow normalizes spaces and underscores to hyphens. If you omit `name`, Grow uses the skill's directory name. |
| `description` | What the skill does and when to use it. Grow reads this to decide whether to invoke the skill. If you omit it, Grow uses the first paragraph of the body. |

Write a specific `description`. It determines when Grow invokes the skill automatically. Name the trigger phrases and use cases.

### Optional Frontmatter Fields

Multi-word frontmatter keys use kebab-case (single-word keys like `model` are written as-is).

| Field | Description |
|-------|-------------|
| `when-to-use` | Trigger phrases for automatic invocation, kept separate from `description`. |
| `allowed-tools` | Declared tools, shown in skill details, as a YAML list or a comma- or space-separated string. This metadata does not restrict tool access; normal session permissions still apply. |
| `argument-hint` | Hint text shown in the slash-command autocomplete (for example, `commit message`). |
| `user-invocable` | Whether you can run the skill as a slash command. Defaults to `true`; set `false` to hide it from slash commands. (To stop the model from invoking a skill, set `disable-model-invocation` instead.) |
| `disable-model-invocation` | When `true`, only your slash command runs the skill -- the model cannot invoke it automatically. Defaults to `false`. |
| `model` | Stored model metadata; currently does not override session sampling. |
| `effort` | Stored reasoning-effort metadata; currently does not override session sampling. |
| `license` | License identifier (for example, `Apache-2.0`). |
| `compatibility` | Environment requirements (for example, `Requires git, docker, jq`). |
| `metadata` | Arbitrary string key-value pairs. Grow promotes `metadata.author` and `metadata.short-description` for display. |

Text metadata values must be YAML strings; booleans and numbers are not converted to text. A non-string `name` uses the directory name, and a non-string `description` uses the body description fallback. Invalid optional text fields are omitted. `allowed-tools` is displayed only when its value is a delimited string or a list containing only strings. See the [configuration-rules contract](../../../../../openspec/specs/configuration-rules/spec.md#requirement-skill-descriptive-frontmatter-preserves-declared-string-types).

---

## Creating Skills with /create-skill

The `/create-skill` command walks you through building a new skill interactively. Grow asks what you want, drafts the files, and writes them to disk.

### How It Works

When you run `/create-skill`, Grow:

1. **Gathers requirements.** Grow asks for the skill name, the scope to save it under, and a description of the workflow you want to capture. Use a name with lowercase letters, digits, and hyphens (2–64 characters, starting and ending with a letter or digit).

2. **Drafts the description.** Grow writes a `description` that states what the skill does, the phrases that trigger it, and the slash command name. You approve or edit the draft before continuing.

3. **Creates the skill directory.** Grow creates the `<scope>/.grow/skills/<name>/` directory, plus `scripts/` or `references/` subdirectories when the skill needs them.

4. **Writes SKILL.md.** Grow writes the frontmatter (`name` and `description`) and a markdown body of instructions, along with any supporting files.

5. **Verifies and confirms.** Grow reads the file back, confirms it wrote correctly, and tells you how to run the skill.

### Choosing a Scope

Grow asks where to save the skill:

- **Project** (`<repo_root>/.grow/skills/<name>/`) -- available only in this repository and shareable with teammates through version control. Grow recommends this scope inside a git repository.
- **User** (`~/.grow/skills/<name>/`) -- available across all your projects.

To share a skill across a team or multiple repositories, commit `.grow/skills/<name>/SKILL.md` to version control or point `[skills].paths` in `~/.grow/config.toml` at a shared skills directory.

The new skill appears in the slash menu within a few seconds, because Grow reloads skills when files change on disk.

---

## Using Skills

### Run a Skill by Name

Each skill is a slash command named after the skill. Run one by typing its name:

```
/commit              # Runs the "commit" skill
/review-pr           # Runs the "review-pr" skill
```

An explicit slash invocation makes the runtime call the registered `load_skill` operation before dependent model work; it does not ask the model whether to load the selected skill. The original prompt and the complete skill group are committed together, with the body stored as a separate context contribution. Failed or unconfirmed publication does not allow sampling with a partially loaded group. To pass arguments, type them after the name:

```
/commit fix the build
```

To browse your skills, type `/` to open the slash-command menu. Grow lists every built-in command and skill and filters them as you type. To inspect and toggle discovered skills interactively, run `/skills` (or `/extensions skills`).

### Qualified Names

When a skill's name collides with another skill or a built-in command, Grow advertises a qualified name prefixed by the skill's scope -- `local:`, `repo:`, `user:`, or the plugin name. Use the qualified form to choose a specific skill:

```
/local:commit        # The "commit" skill from ./.grow/skills/
/user:commit         # The "commit" skill from ~/.grow/skills/
```

### Automatic Invocation

The model can choose `load_skill(name, args)` when the advertised `description` and `when-to-use` match the task. It uses the same loading operation as the user path, but its own eligibility and normal tool permissions apply. Reading `SKILL.md` through a file tool is an ordinary read, not an explicit load.

For example, if a skill's description says "Use when the user wants to commit changes," then saying "commit my changes" can trigger that skill automatically. To require an explicit slash command and prevent automatic invocation, set `disable-model-invocation: true` in the frontmatter.

---

### Loaded snapshots and recovery

A confirmed load records the selected source, arguments, call identity, and exact body snapshot. Recovery and history viewing use that snapshot rather than rereading an edited file or rerunning Hooks. A valid session suspension preserves it; an abnormal restart without that checkpoint withdraws content that the terminated execution had not consumed. Repeating the same slash command intentionally creates a new input and a new load.

See [skill loading](../../../../../openspec/specs/extension-runtime/spec.md#requirement-explicit-skill-loading-shares-one-runtime-operation) and [snapshot recovery](../../../../../openspec/specs/session-timeline/spec.md#requirement-skill-history-replay-is-observational).

---

## Viewing and Toggling Skills

Run `/skills` (or `/extensions skills`) inside the TUI to inspect every discovered skill, see its scope (`local`, `repo`, `user`, or custom `[skills].paths` root), and toggle it for the current session or persist the change to `[skills.toggle]` in `~/.grow/config.toml`.

Skills configured under `[skills].paths` are included, paths matching `[skills].ignore` are hidden completely, and names listed in `[skills].disabled` (or set to `false` in `[skills.toggle]`) remain visible in `/skills` as disabled without entering the model's `<available_skills>` catalog.

---

## Best Practices

1. **Write specific descriptions.** The description drives automatic invocation. "Create git commits" is too vague; "Create well-formatted git commits following conventional commit standards. Use when the user wants to commit changes or asks for /commit." works better.

2. **Include concrete steps.** Skills work best when they give Grow a clear, ordered procedure to follow.

3. **Reference tools by name.** When a skill relies on specific tools (such as `run_terminal_command` or `search_replace`), name them so the model knows what to use.

4. **Keep skills focused.** Write one skill per workflow. A "deploy" skill and a "rollback" skill work better than a single "deploy-and-rollback" skill.

5. **Version-control project skills.** Commit `.grow/skills/` to your repository so the whole team benefits. User skills in `~/.grow/skills/` stay personal and unshared.

6. **Test by running it.** Invoke `/name` and confirm the skill works before you rely on automatic invocation.

Skill frontmatter must be complete, valid YAML. Grow skips malformed headers instead of repairing them into partial metadata. Quote scalar values containing a colon followed by a space, such as `description: "Deploy: push to production"`. Plain Markdown without frontmatter remains supported.
