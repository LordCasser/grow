# Proposal: fix-session-naming-and-resume-titles

## Why

Sessions started via `/goal set` or model `create_goal` bypass `submit_prompt_for` and never run automatic session title generation, leaving `title = None` and `last_prompt = None` so they render as `"New session"` in TUI `/resume` and `"Untitled session"` in terminal titles until a later plain prompt arrives. Meanwhile, multiple runtime and Pager surfaces duplicate inconsistent `title -> last_prompt` fallbacks that ignore `goal_state.objective`, leak abandoned empty sessions as `"New session"` noise into `/resume`, extended search, and Dashboard, expose `"Untitled session"` in `/info`, drop `manual_title` on cold snapshot resume, and risk racing detached full-snapshot metadata writes against concurrent renames or Goal updates.

## What Changes

- Unify automatic session title seeding and async tool-free Solaris sideband refinement across `submit_prompt_for`, active `set_goal_for`, and `GoalCommand::Create`, serializing all title writes (`fallback`, async `run_session_title`, `rename_session`) under a per-session `title_persist_mutex` with title-only partial merge-patches.
- Record `last_prompt` from `format_prompt_display_text(&parts)` on image-only prompts while keeping semantic LLM title claiming gated on non-empty user text.
- Add `GrowSessionMeta::resolved_title(&self) -> Option<&str>` (`title` -> `goal_state.objective` -> `last_prompt`, skipping blank and `"Untitled session"`) as the single authoritative resolution rule across `grow-runtime`, Pager, and CLI surfaces, plus one shared single-line display-cleaning helper.
- Carry `manual_title: bool` on `SessionRuntimeSnapshot` for cold-resume `display_name` restoration, filter truly empty sessions out of `/resume`, extended search, and inactive roster rows, and reject `"Untitled session"` in `/info`.
