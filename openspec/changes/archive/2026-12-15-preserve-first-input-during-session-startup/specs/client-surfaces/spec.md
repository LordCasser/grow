## ADDED Requirements

### Requirement: First input stays with its intended session
Pager SHALL keep user input attached to the target session across project selection, session binding and asynchronous startup.

#### Scenario: Type directly on Welcome outside a project
- **WHEN** the user starts typing or pasting a draft on Welcome in a directory requiring project selection
- **THEN** the composer accepts the complete draft, including numbers and editing keys. Submitting a normal prompt asks for a directory and confirmation queues the full prompt exactly once. Explicit New Session still prompts immediately.

#### Scenario: A fork or worktree is starting
- **WHEN** the user requests an extension view or a mode change during a fork or worktree launch
- **THEN** Pager retains the request for the original operation and cannot issue a second plain session creation.

#### Scenario: The selected session already has a directory
- **WHEN** a user submits a message to a bound session after a dashboard directory change or supplies an initial or subsequent prompt to a CLI fork from a non-project directory
- **THEN** the message takes the selected session's normal delivery path without reopening the directory picker or dropping the input.

#### Scenario: A Welcome draft outlives the need for a picker
- **WHEN** the user begins editing on Welcome and chooses a project through the dashboard before submitting the draft
- **THEN** submitting creates one session in the chosen directory and queues the draft for delivery.
