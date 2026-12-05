# Design: On-demand Skill Loading, Relative Path Resolution & Prompt Guidance

## 1. Shared Skill Body Preparation (`crates/codegen/tools/src/implementations/skills/skill.rs`)

### 1.1 Anchored Skill Base Directory (`skill_base_dir`)
Add a pure helper:
```rust
pub fn skill_base_dir(skill: &SkillInfo) -> Option<PathBuf>
```
- Returns `None` when `skill.path.is_empty()` or `skill.path.contains("://")` (synthetic URI-backed skills have no host directory).
- Computes `Path::new(&skill.path).parent()`:
  - If empty (`Path::new("")`, e.g., bare relative `"SKILL.md"`), anchors to `std::env::current_dir().ok()`.
  - If relative (e.g., `"./SKILL.md"` or `"skills/foo/SKILL.md"`), joins onto `std::env::current_dir().ok()?` and removes trivial `Component::CurDir` (`.`) segments without lexically collapsing `..` across symlinks.
  - If absolute, removes trivial `Component::CurDir` segments without lexically collapsing `..`.

### 1.2 Byte-Bounded Single-Pass Static Location Token Expansion (`expand_static_skill_tokens_bounded`)
Add a bounded single-pass expander obeying `Skill substitutions do not reinterpret inserted values` and `Explicit skill preparation bounds expanded bodies`:
```rust
pub fn expand_static_skill_tokens_bounded(
    body: &str,
    skill: &SkillInfo,
    max_bytes: usize,
) -> Result<String, String>
```
- Resolves **only** static skill-location tokens:
  - `${SKILL_DIR}` -> `skill_base_dir(skill)` as UTF-8 string
  - `${GROW_PLUGIN_ROOT}` -> `skill.plugin_root.as_deref()`
  - `${GROW_PLUGIN_DATA}` -> `skill.plugin_data.as_deref()`
- Leaves `$ARGUMENTS`, `$ARGUMENTS[N]`, `$N`, `${SESSION_ID}`, and all other `$` tokens completely untouched.
- Uses a two-phase single-pass walk (`walk_static_skill_tokens`):
  1. Phase 1 computes the exact expanded byte length with checked arithmetic and returns `Err(...)` before allocating if `total > max_bytes`.
  2. Phase 2 writes literal slices and literal replacement values once into a pre-sized `String`, never re-scanning inserted values.

### 1.3 Fragment- and Percent-Aware Internal Link Resolution (`resolve_skill_internal_links`)
Update `resolve_skill_internal_links(body: &str, skill_dir: &Path) -> String`:
- Anchor `skill_dir` to an absolute path (via the same `anchor_skill_dir` helper) and hoist `dunce::canonicalize(&anchored_skill_dir)` outside the parser loop.
- For each parsed Markdown `Link` / `Image` destination `url`:
  - Skip empty URLs, URI schemes (`url.contains("://")`), and pure intra-document anchors (`url.starts_with('#')`).
  - Resolve the target file under `anchored_skill_dir` while preserving exact filesystem precedence:
    1. If `!Path::new(url.as_ref()).is_absolute()` and `anchored_skill_dir.join(url.as_ref()).exists()`, treat the whole `url` as a literal filename with no fragment (so real files containing `#` or `%` win).
    2. Otherwise split `url` on the first `'#'` into `(path_part, fragment)`. Skip if `path_part.is_empty()` or `Path::new(path_part).is_absolute()`.
       - First test `anchored_skill_dir.join(path_part)`.
       - If absent and `path_part.contains('%')`, strictly percent-decode `path_part` to UTF-8 (rejecting NUL bytes and invalid UTF-8 sequences) and test `anchored_skill_dir.join(&decoded)` (still skipping if the decoded path is absolute).
  - Verify `dunce::canonicalize(&resolved)?.starts_with(&skill_dir_canonical)` so symlinks and `..` cannot escape `skill_dir`.
  - Format the replacement path (appending `#{fragment}` verbatim when a fragment was split) via `skill_link_destination_text`, editing only the destination source span (`skill_link_destination_span`).

### 1.4 Unified Static Body Finalizer & Sync/Async Loaders
Extract one pure shared helper:
```rust
fn prepare_static_skill_body(raw_source: &str, skill: &SkillInfo) -> Result<String, String>
```
1. Strip complete YAML frontmatter via `extract_skill_body(raw_source)`.
2. Expand static location tokens via `expand_static_skill_tokens_bounded(&body, skill, MAX_PREPARED_SKILL_BODY_BYTES)?` **before** link resolution (so a `skill_dir` name containing `${GROW_PLUGIN_ROOT}` cannot be re-expanded after link rewriting).
3. If `let Some(skill_dir) = skill_base_dir(skill)`: rewrite Markdown internal links via `resolve_skill_internal_links(&body, &skill_dir)`.
4. Enforce `resolved.len() <= MAX_PREPARED_SKILL_BODY_BYTES` before returning.

Expose two thin wrappers sharing `prepare_static_skill_body`:
- `load_skill_body_for_catalog_sync(skill: &SkillInfo) -> Result<String, String>`:
  - If `let Some(body) = skill.body.as_ref()` -> return `Ok(body.clone())` (honors `Loaded skill bodies preserve empty snapshots`).
  - If `skill.path.contains("://")` -> return `Err(...)`.
  - Read via `read_skill_body_file_sync` (`std::fs::File::open` + `.take((MAX_SKILL_BODY_FILE_BYTES + 1) as u64)`, 1 MiB + 1 probe byte, strict UTF-8).
  - Return `prepare_static_skill_body(&source, skill)`.
- `load_preloaded_skill_content(skill: &SkillInfo) -> Result<String, String>` (async, called by `resolve_preloaded_skills` in `crates/codegen/agent/src/prompt/skills.rs`):
  - Same snapshot / synthetic checks, reads via async `read_skill_body_file`, returns `prepare_static_skill_body(&source, skill)`.
- Keep existing `load_skill_content` and `prepare_skill_content` signatures and custom `SubstitutionContext` behavior intact for existing callers/tests.

## 2. Solaris Skills Surface (`crates/grow-runtime/src/presets.rs::build_skills_surface`)

1. Derive a collision-free Solaris `SKILL_ID` via `solaris_skill_id(skill: &SkillInfo) -> String`:
   - Plugin skill (`skill.plugin_name: Some(plugin)`): `format!("{}/{}", canonical_skill_id(plugin), canonical_skill_id(&skill.name))` (valid two-segment Solaris `SKILL_ID`, preventing native vs plugin collisions).
   - Native skill: `canonical_skill_id(&skill.name)`.
2. Iterate `skills` in precedence order, reserving `id` in `seen_ids` **before** checking `skill.enabled && !skill.disable_model_invocation` or loading the file, so a disabled, model-disabled, or unreadable higher-precedence skill never silently falls back to a lower-precedence shadow with the same identity.
3. Load and prepare body via `tools::implementations::skills::skill::load_skill_body_for_catalog_sync(skill)`:
   - On `Err(err)` (unreadable file, invalid UTF-8, `> 1 MiB` source or expanded body, synthetic path with `body: None`): log `tracing::warn!` and skip (never emit truncated or fabricated bodies on error).
   - On `Ok(body)` where `body.trim().is_empty()` (valid readable skill with empty body or empty preloaded snapshot): Solaris `normalize_skill_definition` rejects empty bodies with `400 invalid-skill`, so substitute `# {name}\n\n{desc}` as the minimal non-empty Solaris payload.
4. For filesystem-backed skills (`let Some(skill_dir) = skill_base_dir(skill)`), prepend at byte 0 (preserving grounding even in Solaris >32 KiB overflow previews):
   ```text
   Base directory for this skill: <skill_dir>
   Resolve any relative paths mentioned in this skill against this base directory (not the project working directory), and strip any `#anchor` fragment before calling file-reading tools.

   <body>
   ```
   Synthetic skills without a host directory omit the base-directory header.
5. Check `final_body.len() <= solaris_agent::MAX_SKILL_BODY_BYTES`; if exceeded, log `tracing::warn!` and skip.
6. Build `solaris_agent::SkillDefinition::new(id, desc.clone(), final_body).with_name(skill.name.clone())`, and attach `.with_when_to_use(w)` **only** when `skill.when_to_use` is `Some(raw)` with trimmed non-empty text distinct from `desc`.

## 3. System Prompt Guidance & Worktree/Orchestrator Alignment

1. **`crates/codegen/agent/prompts/foundation/mandatory-core.md`** (shared by Primary and Subagent; must keep `READ_ONLY_GUIDANCE_BUDGET_BYTES = 8,192` and `CHILD_GUIDANCE_BUDGET_BYTES = 8,704` green with headroom to spare, targeting ≤ 260 bytes added):
   ```xml
   <skills>
   Use `load_skill` for on-demand skills. Skill-relative paths belong to the skill's base dir (`Base directory for this skill` or `<skill path>` dir), not cwd; read companion files with your file tool using absolute paths (strip `#anchor`).
   </skills>
   ```
2. **`crates/grow-runtime/src/presets.rs`**:
   - Clarify `Isolated Worktree Constraint` (both subagent profile construction sites): `"Always use relative file paths for workspace files; writes targeting absolute paths outside your assigned worktree are rejected (reading external skill companion files by absolute path is permitted)."`
   - Add a 1-line coordination rule in `render_orchestrator_system_prompt` instructing Orchestrator to resolve skill-relative paths against the skill's `Base directory for this skill` using its file-reading tool with absolute paths (stripping `#anchor`).

## 4. Verification Plan

- **Unit tests (`tools`)**:
  - `skill_base_dir`: absolute path, `./SKILL.md`, bare `"SKILL.md"`, synthetic `bundled://...`, empty path, and `.` normalization.
  - `expand_static_skill_tokens_bounded`: single-pass expansion of `${SKILL_DIR}` / `${GROW_PLUGIN_ROOT}` / `${GROW_PLUGIN_DATA}`, non-cascading inserted values, `$ARGUMENTS`/`$0`/`${SESSION_ID}` preserved untouched, and pre-allocation rejection when expansion exceeds `max_bytes`.
  - `resolve_skill_internal_links`: `#fragment` links (`reference/routing.md#workflow-questions`), pure `#top` anchors untouched, literal `#`/`%` filenames win, `%20` percent-encoded relative links resolved inside `skill_dir`, already-absolute paths (including `${SKILL_DIR}/...#sec`) untouched, relative `skill_dir` anchored to absolute paths, and symlink/`..` escape rejection.
  - `load_skill_body_for_catalog_sync` & `load_preloaded_skill_content`: frontmatter stripping, `${SKILL_DIR}` expanded before link resolution (no cascade), link resolution, preloaded/empty snapshot preservation, and `> 1 MiB` / synthetic-no-body errors.
- **Unit tests (`agent`)**:
  - `resolve_preloaded_skills` expands `${SKILL_DIR}` and resolves `#fragment` internal links.
  - `prompt::context::tests` (`child_rendered_template_is_compact`, `rendered_prompt_size_general_purpose`, `rendered_prompt_size_read_only`) and `prompt::template::tests::test_template_vars_are_always_guarded` all pass, with `<skills>` rendered in both Primary and Subagent prompts.
- **Unit & E2E tests (`grow-runtime`)**:
  - `build_skills_surface`: frontmatter stripped, `Base directory for this skill:` header emitted for filesystem skills and omitted for synthetic snapshots, Markdown links (including `#fragment` and `%20`) resolved, `${SKILL_DIR}` expanded, `when_to_use` forwarded only when distinct from `desc`, plugin IDs namespaced `<plugin>/<name>` without colliding with native IDs, `seen_ids` blocks fallback from disabled/model-disabled/unreadable higher-precedence skills, and `> 1 MiB` / unreadable skills skipped without fabricated bodies.
  - `presets::tests`: Orchestrator prompt includes skill base-dir guidance, and worktree-isolated subagent constraint clarifies workspace vs external skill reads.
  - `e2e_runtime::e2e_skills_knowledge_file_toolset_hashline_webfetch_and_headless_clamps`: seed `references/rules.md` linked as `[Rules](references/rules.md#clippy)` and `${SKILL_DIR}/check.sh` and verify the decoded Solaris `load_skill` receipt contains `Base directory for this skill:`, the contiguous absolute path `[Rules](<canon>/references/rules.md#clippy)`, expanded `<canon>/check.sh`, no raw YAML frontmatter, and `<skills>` guidance in the system prompt.
