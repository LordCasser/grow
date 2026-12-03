## ADDED Requirements

### Requirement: Legacy and IME terminal encodings open the Agent Dashboard via `Ctrl+\`
Pager SHALL canonicalize terminal encodings of `Ctrl+\` and `Ctrl+]` before action lookup so `Ctrl+\` reliably toggles the Agent Dashboard and `Ctrl+]` cycles sessions across non-Kitty terminals and IME layouts. Specifically, `KeyboardNormalizer` SHALL map raw C0 `\u{001c}` / `\u{001d}`, macOS Chinese IME `Ctrl+、`, crossterm legacy Unix `0x1D` (`Ctrl+5` → `Ctrl+]`), and crossterm legacy Unix `0x1C` (`Ctrl+4` → `Ctrl+\`, except on local macOS VS Code family where `ToggleQueue` owns `Ctrl+4`).

#### Scenario: Legacy Unix terminal sends 0x1C for Ctrl+\
- **WHEN** a non-VS-Code terminal without Kitty Keyboard Protocol sends `0x1C` (parsed by crossterm as `Ctrl+4`) while viewing an agent or welcome screen
- **THEN** `KeyboardNormalizer` canonicalizes it to `Ctrl+\` and dispatches `Action::OpenDashboard`.

#### Scenario: Chinese IME under KKP sends Ctrl+、 for physical Ctrl+\
- **WHEN** a terminal sends `KeyCode::Char('、')` with `KeyModifiers::CONTROL`
- **THEN** `KeyboardNormalizer` canonicalizes it to `Ctrl+\` and dispatches `Action::OpenDashboard`.

### Requirement: Live session title generation updates the terminal window title
`RuntimeController` SHALL emit `RuntimeEvent::SessionTitleUpdated` whenever a session's title is established or renamed, and Pager SHALL update `generated_session_title` (and `display_name` on manual rename) so `TitleManager` reflects the active session topic in the terminal title instead of remaining on `"Untitled session"`. Empty sessions without a real title SHALL omit the placeholder `"Untitled session"` from `generated_session_title`. On the first non-empty user prompt of an untitled session, `RuntimeController` SHALL immediately publish a sanitized fallback title derived from the prompt and asynchronously run a tool-free Solaris sideband request (`purpose = "session_title"`, structured JSON schema) to refine the title unless the user manually renames the session first.

#### Scenario: First prompt replaces empty title and refines via sideband
- **WHEN** a user sends the first prompt in a new session
- **THEN** `RuntimeController` immediately emits `RuntimeEvent::SessionTitleUpdated` with a prompt-derived fallback title and asynchronously updates and emits a concise LLM-generated title (unless a manual rename occurred), updating the terminal title via `TitleManager`.

#### Scenario: Manual session rename overrides auto-generated title
- **WHEN** a user renames an open session via `rename_session`
- **THEN** `RuntimeController` sets `manual_title = true`, emits `RuntimeEvent::SessionTitleUpdated { is_manual: true }`, and subsequent background title generation SHALL NOT overwrite the manual title.

### Requirement: Authoritative session recap gating prevents duplicate and stale recaps
`RuntimeController` and Pager SHALL enforce authoritative recap gating and correlation so automatic return-from-away recaps never duplicate on the same session state, never land after newer user input, and render as concise plain-text one-line summaries generated via tool-free Solaris sideband (`purpose = "recap"`). Automatic recaps SHALL require at least 3 completed main turns, strictly more completed main turns than the last committed recap (manual or auto), and at least 3 minutes elapsed since the last completed main turn; concurrent recaps SHALL be rejected via single-flight serialization; recaps whose `recap_epoch` advanced during generation or whose `away_period_id` is stale or whose target agent is no longer idle SHALL be dropped without display.

#### Scenario: Repeated away periods without new turns do not duplicate auto recap
- **WHEN** an automatic recap has already been committed for the current completed main turn count and the user later leaves and returns without completing a new main turn
- **THEN** the runtime auto-recap gate suppresses generation and no second `◆ Recap` block is appended.

#### Scenario: Stale or late auto recap is dropped
- **WHEN** an automatic recap completes after a newer away period began, after a new prompt bumped `recap_epoch`, or after the session ceased to be idle
- **THEN** the recap is discarded and not appended to scrollback.
