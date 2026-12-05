# Proposal: Fix on-demand skill loading, relative path resolution, and skill prompt guidance

## Background & Problem

In Grow v3, `build_skills_surface` (`crates/grow-runtime/src/presets.rs`) registers discovered skills into Solaris's pure-data `SkillDefinition` catalog for native `load_skill` / `search_skills` execution. Currently it reads each skill file with raw `std::fs::read_to_string(&skill.path)` and omits Grow's established skill body preparation pipeline:

1. **Unresolved relative Markdown links**: `resolve_skill_internal_links` is never invoked, so links such as `[交接契约](references/handoffs.md)` and `[Rust 编码原则](references/rust.md)` stay relative. Models pass those bare paths to `read_file` / `hashline_read`, which resolve relative paths against the project working directory and fail.
2. **Missing skill base directory context**: Solaris `SkillDefinition` is intentionally host-path-free (`load_skill` returns `{ id, name, description, content, ... }` with no `path` field). Even for skills referencing companion files in inline code or plain prose (e.g. `` `references/authoring-contract.md` `` or `node bin/archify.mjs`), the model has no base directory to resolve against, triggering failed reads, spurious `search_tools` queries, and ad-hoc shell `find` searches.
3. **Missing static preparation & catalog hygiene**:
   - YAML frontmatter is not stripped (`extract_skill_body`), static location tokens (`${SKILL_DIR}`, `${GROW_PLUGIN_ROOT}`, `${GROW_PLUGIN_DATA}`) are not expanded (bounded), preloaded `skill.body` snapshots are ignored, and file reads are not bounded to 1 MiB (`MAX_SKILL_BODY_FILE_BYTES`) or checked against `solaris_agent::MAX_SKILL_BODY_BYTES`.
   - `disable_model_invocation: true` skills are still registered into the model-facing `load_skill` surface, and plugin skills ignore `skill.plugin_name` when deriving Solaris `SKILL_ID`s (allowing native/plugin ID collisions).
   - `.with_when_to_use(desc)` duplicates `description` verbatim in Solaris's `<available_skills>` listing instead of forwarding authored `skill.when_to_use`, doubling catalog token usage and prematurely pushing `SkillDisclosureMode::Auto` into `search` mode.
   - `resolve_skill_internal_links` fails to resolve relative Markdown links carrying `#fragment` anchors (e.g. `reference/routing.md#workflow-questions`) or percent-encoded filenames (`references/my%20guide.md`).
4. **Missing / conflicting system prompt guidance**:
   - `crates/codegen/agent/prompts/foundation/mandatory-core.md` gives neither primary nor subagent models rules for resolving skill companion paths (nor stripping `#anchor` fragments before calling file-reading tools).
   - `render_orchestrator_system_prompt` bypasses `mandatory-core.md` despite mounting `skills_knowledge`, and `Isolated Worktree Constraint` states `"Always use relative file paths"` without clarifying that external skill companion files may be read via absolute paths.
   - Archived `openspec/specs/extension-runtime/spec.md` still specifies the superseded v2 `load_skill({ resource })` parameter rather than Solaris v0.20's `{ id }`-only `load_skill` + normal file-reading tool flow.

## Goals

- Unify on-demand (`build_skills_surface`) and preloaded (`resolve_preloaded_skills`) skill body preparation around `tools::implementations::skills::skill` with bounded 1 MiB reading, YAML frontmatter stripping, byte-bounded single-pass static location token expansion (`${SKILL_DIR}`, `${GROW_PLUGIN_ROOT}`, `${GROW_PLUGIN_DATA}`), and fragment-/percent-aware internal Markdown link resolution.
- Prepend an unambiguous `Base directory for this skill: <abs_dir>` header inside `SkillDefinition.body` for filesystem-backed skills loaded via `load_skill`, so both resolved Markdown links and non-link relative paths resolve cleanly against the skill directory.
- Honor `disable_model_invocation`, namespace plugin skills as `<plugin>/<name>`, reserve Solaris IDs first-wins before eligibility filtering (preventing fallback to lower-precedence shadows), forward distinct authored `when_to_use`, and skip unreadable/oversized skills with a warning.
- Add compact `<skills>` guidance to `mandatory-core.md` (fitting within existing subagent byte-budget tests), align `Isolated Worktree Constraint` and `render_orchestrator_system_prompt`, and reconcile `extension-runtime/spec.md` with Solaris v0.20 `load_skill`.

## Non-Goals

- Modifying upstream `solaris-agent` SDK wire/schema definitions.
- Scanning skill directories into `SkillDefinition::resources` (Solaris accepts only relative POSIX paths and recursive startup traversal across hundreds of companion files adds I/O without providing host path grounding).
- Rewriting non-link code spans or plain prose inside `resolve_skill_internal_links` (preserving `Skill link resolution edits only destination text`).
- Implementing host-side v3 `/skill` slash-command expansion (`grow/skillSelection` + `$ARGUMENTS`) or refactoring `render_agent_system_prompt_with_rules` preloaded skill error handling / minijinja escaping (both tracked as separate items in `openspec/backlog.md`).
