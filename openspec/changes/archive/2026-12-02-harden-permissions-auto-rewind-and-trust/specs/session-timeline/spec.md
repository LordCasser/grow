## ADDED Requirements

### Requirement: Rewind honors requested scope and previews affected workspace files
`/rewind` preview SHALL compute and report the actual workspace files that would be modified or deleted for `All` and `FilesOnly` scopes (and an empty file list for `ConversationOnly`) without mutating disk. `/rewind` execution SHALL strictly honor `RewindScope`: `ConversationOnly` SHALL rewind only the Solaris conversation timeline while preserving workspace files on disk; `FilesOnly` SHALL rewind only workspace files via shadow-git checkpoints while preserving conversation history; `All` SHALL rewind both and invalidate stale recap epochs.

#### Scenario: Conversation-only rewind preserves workspace edits on disk
- **WHEN** a file was edited during a turn and the user confirms `/rewind` with `ConversationOnly`
- **THEN** preview reports zero affected files and execution rewinds conversation history while leaving the edited file on disk untouched

#### Scenario: Files-only rewind restores workspace files without truncating conversation
- **WHEN** a file was edited during a turn and the user confirms `/rewind` with `FilesOnly`
- **THEN** preview lists the modified file and execution restores the file from the shadow-git checkpoint while keeping all conversation turns intact
