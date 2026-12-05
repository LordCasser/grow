# Tasks: fix-skill-loading-and-relative-paths

- [x] 1. Author OpenSpec proposal, design, delta specs (`configuration-rules` & `extension-runtime`), and tasks and validate strict OpenSpec schema
- [x] 2. Run independent `software-architect` adversarial review on the design and incorporate all Blocking/Important findings (B1-B4, I1-I4)
- [x] 3. Implement `skill_base_dir`, `expand_static_skill_tokens_bounded`, fragment/percent-aware `resolve_skill_internal_links`, and unified `load_skill_body_for_catalog_sync` / `load_preloaded_skill_content` in `crates/codegen/tools/src/implementations/skills/skill.rs`
- [x] 4. Update `resolve_preloaded_skills` in `crates/codegen/agent/src/prompt/skills.rs` and add compact `<skills>` guidance in `crates/codegen/agent/prompts/foundation/mandatory-core.md` (preserving existing subagent byte budgets)
- [x] 5. Update `build_skills_surface` (`solaris_skill_id` plugin namespacing, first-wins `seen_ids`, `disable_model_invocation`, distinct `when_to_use`, bounded loading, `Base directory for this skill:` header), `Isolated Worktree Constraint`, and `render_orchestrator_system_prompt` in `crates/grow-runtime/src/presets.rs`
- [x] 6. Add comprehensive unit and E2E tests in `tools`, `agent`, and `grow-runtime` covering all scenarios, security bounds, path/fragment/percent edge cases, and prompt budgets
- [x] 7. Run targeted test suites + `openspec validate --all --strict --no-interactive` and perform independent `software-architect` code review
- [x] 8. Archive OpenSpec change and re-run full OpenSpec + archived validation
