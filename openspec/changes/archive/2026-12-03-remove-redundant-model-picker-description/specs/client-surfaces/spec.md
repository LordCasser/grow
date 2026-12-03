# client-surfaces Specification Delta

## MODIFIED Requirements

### Requirement: Bootstrap model catalog matches runtime ModelInfo schema
Pager SHALL construct its pre-session bootstrap `ModelState` from `RuntimeConfig` using `grow_runtime::types::ModelInfo::from_resolved` so typed `provider_id`, `protocol`, `context_window`, `accepts_images`, and `reasoning_efforts` match session-hydrated catalogs before `SessionCreated`, without synthesizing redundant `"{provider_id} · {protocol}"` text into `ModelInfo.description` (which would repeat the `<provider>/` prefix and leak wire-protocol names in `Pick model` / `/model` lists).

#### Scenario: Pre-session Pick model shows provider descriptions and full metadata
- **WHEN** Pager builds bootstrap `ModelState` from `RuntimeConfig` before any session is created
- **THEN** each `ModelInfo` matches `ModelInfo::from_resolved` with `description: None` (so `Pick model` renders clean `<provider>/<model>` rows without redundant provider/protocol suffixes) while carrying typed `provider_id`, `protocol`, `context_window`, `accepts_images`, and `reasoning_efforts`
