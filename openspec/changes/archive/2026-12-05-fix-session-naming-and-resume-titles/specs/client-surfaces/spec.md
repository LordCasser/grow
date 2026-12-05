## MODIFIED Requirements

### Requirement: Live session title generation updates the terminal window title
`RuntimeController` SHALL emit `RuntimeEvent::SessionTitleUpdated` whenever a session's title is established or renamed, and Pager SHALL update `generated_session_title` (and `display_name` on manual rename, including cold resume via `SessionRuntimeSnapshot.manual_title`) so `TitleManager` and all session-resume surfaces (TUI `/resume` picker, `/resume` extended search, CLI `grow --resume` / `grow --continue`, `grow sessions`, Dashboard, `/info`, and startup terminal title) agree on the active session's title instead of falling back to `"New session"` or `"Untitled session"`. Empty sessions without a real title SHALL omit the placeholder `"Untitled session"` from `generated_session_title` and `/info`, SHALL NOT appear as `"New session"` entries in TUI `/resume` or extended search, and SHALL emit `title = None` in inactive roster projections. On the first non-empty user prompt OR first active Goal objective (`/goal set`, active `set_goal_for`, or model `create_goal`) of an untitled session, `RuntimeController` SHALL immediately persist and publish a sanitized fallback title derived from that text and asynchronously run a tool-free Solaris sideband request (`purpose = "session_title"`, structured JSON schema) to refine, persist, and publish the title via serialized title-only partial merge-patches unless the user manually renames the session first. Image-only prompts SHALL record their display summary in `last_prompt` so the session remains visible in `/resume` and Dashboard without consuming the semantic LLM title slot.

#### Scenario: First prompt replaces empty title and refines via sideband
- **WHEN** a user sends the first prompt in a new session
- **THEN** `RuntimeController` immediately persists via title-only merge-patch and emits `RuntimeEvent::SessionTitleUpdated` with a prompt-derived fallback title and asynchronously persists and emits a concise LLM-generated title (unless a manual rename occurred), keeping the terminal title and TUI `/resume` title identical.

#### Scenario: Active Goal-started session without a prior user prompt generates and persists a session title
- **WHEN** a user starts an untitled session via `/goal set <objective>` or the model creates a Goal via `create_goal` before any plain user prompt has titled the session
- **THEN** `RuntimeController` immediately persists a fallback title derived from the Goal objective, emits `RuntimeEvent::SessionTitleUpdated`, and asynchronously refines and persists the title via `run_session_title`, so both the terminal window title and TUI `/resume` display the generated session title instead of `"New session"`.

#### Scenario: Non-active Goal updates do not trigger background title generation
- **WHEN** `set_goal_for` is invoked with a `Paused`, `Completed`, or `Blocked` Goal (such as `/goal pause` or `CancelTurn { pause_goal: true }`) on an untitled session
- **THEN** `RuntimeController` SHALL NOT consume `title_generation_claimed` or spawn a `run_session_title` LLM request.

#### Scenario: Manual session rename overrides auto-generated title
- **WHEN** a user renames an open session via `rename_session`
- **THEN** `RuntimeController` sets `manual_title = true`, serializes a title-only partial merge-patch (`title` + `manualTitle`) under the per-session title persistence mutex, emits `RuntimeEvent::SessionTitleUpdated { is_manual: true }`, and subsequent background title generation SHALL NOT overwrite the manual title or concurrent non-title metadata such as `goal_state`.

#### Scenario: Manual session rename survives cold snapshot resume without clobbering live renames
- **WHEN** a manually renamed session is resumed via `SessionRuntimeSnapshot`
- **THEN** `SessionRuntimeSnapshot` carries `manual_title: true` and Pager's `apply_snapshot_to_agent` restores `display_name` when `agent.display_name` is `None`, while never overwriting an already-set local `display_name`.

#### Scenario: Empty untitled sessions do not pollute resume picker, extended search, or inactive dashboard rows while image-only sessions remain visible
- **WHEN** an opened session has no persisted title, no Goal objective, and no recorded prompt
- **THEN** `session_list_entry_to_picker_entry` and `Effect::DeepSearchSessions` omit it from TUI `/resume` (falling back to global scope when no titled sessions remain in the current directory), `session_list_entry_to_roster` emits `title = None` so inactive empty sessions are hidden from the Dashboard, `/info` omits `"Untitled session"`, and a session with an image-only prompt records its display summary in `last_prompt` so it remains discoverable while keeping semantic title generation available for a subsequent text prompt.
