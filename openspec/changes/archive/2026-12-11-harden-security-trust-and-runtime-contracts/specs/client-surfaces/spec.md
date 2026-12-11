## ADDED Requirements

### Requirement: Local `/trajectory` viewer enforces capability token, Host validation, XSS escaping, and bounded reads
The local `/trajectory` HTTP server SHALL generate an unguessable per-launch capability token in its URL path, reject requests with non-loopback `Host` headers, send a restrictive `Content-Security-Policy`, HTML-escape all record metadata rendered in the DOM, serve `HEAD` requests via file metadata without parsing `journal.jsonl`, and bound per-request journal reads. Silent auto-update archive downloads SHALL enforce `RELEASE_ARCHIVE_MAX_BYTES`.

#### Scenario: Unauthenticated root request or foreign Host header is rejected
- **WHEN** a browser page probes `/api/records` without the launch capability token or sends `Host: attacker.rebind.invalid`
- **THEN** the `/trajectory` server rejects the request without reading or returning `journal.jsonl` records.

#### Scenario: Malicious HTML in record kind or conversation ID is escaped
- **WHEN** a journal record contains `<img src=x onerror=alert(1)>` in `kind`, `type`, or `conversationId`
- **THEN** the trajectory viewer escapes all HTML entities and renders the literal text without executing script.
