## MODIFIED Requirements

### Requirement: Goal usage surfaces show measured cache-hit rates

Pager SHALL show a Goal-specific input cache-hit rate alongside Goal token usage in the compact status bar, detail overlay, and read-only Goal transcript details. It SHALL divide cached input by cached plus uncached classified input; unclassified input and historical consumption without categories SHALL NOT become zero-hit samples. In the compact top-right status bar, Goal metrics SHALL use the same compact v3 grammar as the ordinary session usage slot (`<tokens> tok · <cache>` or `<tokens>/<budget> tok · <cache>`, integer rounded cache percentage, `~<pct>% cache` when cache classification or total usage is incomplete, and `N/A cache` with no valid classified-input denominator). Detail overlays and read-only Goal transcript blocks SHALL retain two-decimal percentage precision and explicit `measured` qualifiers. Goal budget consumption and token-total completeness remain independent of this ratio.

#### Scenario: Fully classified Goal input

- **WHEN** a Goal has 200 cached and 300 uncached input tokens with no unknown usage
- **THEN** the compact top-right Goal status bar shows `580 tok · 40% cache` without a partial-measurement qualifier, while the Goal detail overlay shows `40.00%`.

#### Scenario: Partially classified or incomplete Goal input

- **WHEN** a Goal has classified input plus unclassified input, historical consumption without categories, or an incomplete usage marker
- **THEN** the compact top-right Goal status bar shows the rate from classified input with the `~` qualifier (`~40% cache`) and the detail overlay shows `measured 40.00%`; the unknown portion does not lower the percentage.

#### Scenario: No classified input

- **WHEN** a Goal has only unclassified input, only unknown consumption, or zero input
- **THEN** its compact status bar shows `N/A cache` and its detail overlay shows `N/A` rather than `0%` or an inferred cache miss.

#### Scenario: Other behavior modes without Goal

- **WHEN** Plan or Workflow is active without a Goal
- **THEN** the existing ordinary session usage status continues to show its session cache-hit rate in `<tokens> tok · <cache>` format.

## ADDED Requirements

### Requirement: Header context meter projects Solaris context_budget estimatedInputTokens

`grow-runtime` SHALL parse `session.context_budget(Some("main"))` using Solaris's canonical `estimatedInputTokens`, `contextTokens`, and optional `softTriggerTokens` fields when building `ContextInfo` for session snapshots and `RuntimeEvent::ContextUpdated` events, and SHALL emit `RuntimeEvent::ContextUpdated` when model, agent, or behavior bindings change.

#### Scenario: Non-empty conversation reports live estimated context usage instead of zero

- **WHEN** Solaris `context_budget` returns `estimatedInputTokens = 18420`, `contextTokens = 475000`, and `softTriggerTokens = 344000`
- **THEN** `grow-runtime` populates `ContextInfo { used: 18420, total: 475000, auto_compact_threshold_percent: 72, .. }` so the top-right context meter displays live context usage rather than `0 / 475K`.

#### Scenario: Model or agent switch publishes updated context budget immediately

- **WHEN** a session changes its active model, agent, or behavior binding
- **THEN** `grow-runtime` recomputes `ContextInfo` from Solaris `context_budget` and emits `RuntimeEvent::ContextUpdated` immediately without waiting for the next turn.
