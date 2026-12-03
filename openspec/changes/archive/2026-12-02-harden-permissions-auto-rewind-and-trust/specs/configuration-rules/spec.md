## ADDED Requirements

### Requirement: Windows folder trust resolves native filesystem entity identity
Folder trust identity resolution on Windows SHALL query the native volume serial number and file index via `GetFileInformationByHandle` with `FILE_FLAG_BACKUP_SEMANTICS` and full sharing flags rather than returning `Unsupported`, enabling persistent workspace trust verification across platforms.

#### Scenario: Windows platform compiles and resolves native volume/file identity
- **WHEN** `filesystem_entity_identity` is built for Windows targets
- **THEN** it populates `FilesystemEntityIdentity::Windows { volume_serial_number, file_index }` from `GetFileInformationByHandle`
