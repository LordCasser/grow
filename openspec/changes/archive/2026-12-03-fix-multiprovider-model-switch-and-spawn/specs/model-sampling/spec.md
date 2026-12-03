## ADDED Requirements

### Requirement: Multi-protocol provider primary group follows declared provider defaults
`grow-runtime` SHALL derive each provider's primary `(protocol, base_url)` Solaris grouping from the provider's declared `[provider.<id>].api_backend` and `[provider.<id>.options].base_url` rather than alphabetical model iteration order. Models matching their provider's declared default protocol and base URL SHALL retain their canonical `<provider>/<slug>` Solaris catalog key so `conversation_spawn` accepts canonical model IDs for those models. Subagent runtime entries SHALL canonicalize any synthetic Solaris provider suffix (`<provider>--<protocol>[--<hash>]/<slug>`) back to `<provider>/<slug>` before emitting `SubagentEntry` / `SubagentUpdated`.

#### Scenario: Mixed-protocol provider keeps canonical keys for default-backend models
- **WHEN** `[provider.magpie]` declares `api_backend = "responses"` and defines both `claude-opus-5-5` (overriding `api_backend = "messages"`) and `grok-4.7-fast` (inheriting `responses`)
- **THEN** `grok-4.7-fast` maps to Solaris catalog key `magpie/grok-4.7-fast` (accepted by `conversation_spawn` with `"magpie/grok-4.7-fast"`), and `claude-opus-5-5` maps to `magpie--anthropic-messages/claude-opus-5-5`

#### Scenario: Subagent entry canonicalizes synthetic Solaris model key
- **WHEN** a child conversation's Solaris `activeBinding.model` is a synthetic split-protocol key such as `magpie--anthropic-messages/glm-5.4` or `magpie--openai-responses/grok-4.7-fast`
- **THEN** `build_subagent_entry_from_conv` projects the canonical Grow model key (`magpie/glm-5.4` or `magpie/grok-4.7-fast`) into `SubagentEntry.model`
