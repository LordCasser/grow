## ADDED Requirements

### Requirement: Loopback LLM providers do not require an API key at startup
`RuntimeConfig::validate_llm_configuration` SHALL permit a configured default model without `api_key` or `env_key` when its `base_url` targets a loopback host (`127.0.0.1`, `localhost`, or `::1`), matching runtime provider registration while continuing to require credentials for non-loopback endpoints.

#### Scenario: Local loopback provider omits api_key and env_key
- **WHEN** the default model's `base_url` is `http://127.0.0.1:3425/v1` (or `localhost` / `[::1]`) with neither `api_key` nor `env_key` configured
- **THEN** `validate_llm_configuration` succeeds

#### Scenario: Remote provider omits api_key and env_key
- **WHEN** the default model's `base_url` targets a non-loopback host with neither `api_key` nor `env_key` configured
- **THEN** `validate_llm_configuration` returns an error
