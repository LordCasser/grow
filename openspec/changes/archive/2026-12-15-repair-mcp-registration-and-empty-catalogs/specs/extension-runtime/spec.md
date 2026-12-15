## ADDED Requirements

### Requirement: Fresh sessions observe concurrent MCP catalog changes
Grow SHALL keep the Solaris dynamic tool groups of each open session synchronized with completed per-server MCP catalogs, including changes that complete during session creation or loading. The host SHALL honor session tool overrides and avoid awaiting unrelated handshakes.

#### Scenario: A server becomes ready while another is still listing
- **WHEN** a server publishes its tools between the initial tool snapshot and registration of a session while a second server has not responded to tools/list
- **THEN** the session can use the ready group without waiting for the second server or another notification.

#### Scenario: The last tool disappears
- **WHEN** a ready server publishes a tools/list_changed notification and its refreshed catalog is empty
- **THEN** its old tools disappear from open sessions and other servers remain available.

#### Scenario: A previously ready connection is replaced
- **WHEN** the previous connection has been retired and the new server is still connecting or listing its tools
- **THEN** the next dynamic surface update withdraws the previous tools. Other groups remain usable, and the replacement tools become available after a successful listing.
