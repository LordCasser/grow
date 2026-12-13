## MODIFIED Requirements

### Requirement: Discovery results reflect the conversation receipt
Grow SHALL project live and replayed Solaris search_tools and search_skills receipts with consistent counts. The client SHALL separate returned tools from admitted tools, show explicit names selection and scoped queries, preserve the Skill system action, and distinguish pending, missing or malformed, empty and failed results.

#### Scenario: Native search returns a page
- **WHEN** a scoped search returns tools or skills with a totalMatched larger than the page
- **THEN** the client shows the returned count and total, retains the page details and identifies tool admissions independently of matches.

#### Scenario: Batch tool selection
- **WHEN** search_tools selects canonical names and Solaris admits them
- **THEN** the client labels the selection, shows requested names and actual admissions and replays the same information from history.

#### Scenario: Empty or unavailable results
- **WHEN** an in-flight search, an unparseable or absent receipt, a failed call and a successful empty page are rendered
- **THEN** only an explicit successful empty result is labelled zero and the failure remains inspectable.

#### Scenario: Selection remains distinct from searching during activity and replay
- **WHEN** a parent or child conversation issues `search_tools` with a names array
- **THEN** the running activity and Dashboard identify activation. The live and replayed activity group counts one activation request for the entire batch separately from searches, without splitting the group.
