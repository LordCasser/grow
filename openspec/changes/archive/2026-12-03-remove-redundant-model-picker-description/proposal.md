# Proposal: remove-redundant-model-picker-description

## Why
In `Pick model` and `/model` autocomplete, each row already displays the canonical `<provider>/<model>` identifier (e.g. `magpie/gpt-6.2-sol`), yet `ModelInfo::from_resolved` synthesized `description: Some("{provider_id} · {protocol}")`, causing the picker to render a redundant, truncated right-hand column (`magpie · openai-respo…`) that repeats the provider prefix and leaks internal wire-protocol names.

## What Changes
- Set `description: None` in `grow_runtime::types::ModelInfo::from_resolved` while retaining typed `provider_id`, `protocol`, `context_window`, `accepts_images`, and `reasoning_efforts`.
- Update the `Bootstrap model catalog matches runtime ModelInfo schema` requirement in `openspec/specs/client-surfaces/spec.md` and corresponding unit tests to reflect no fabricated provider/protocol description in model pickers.
