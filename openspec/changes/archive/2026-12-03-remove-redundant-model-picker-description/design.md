# Design: remove-redundant-model-picker-description

- `crates/grow-runtime/src/types.rs::ModelInfo::from_resolved`: stop fabricating `description: Some(format!("{} · {}", entry.provider_id, entry.protocol.as_wire_type()))`; emit `description: None`. Typed `provider_id: Some(...)` and `protocol: Some(...)` remain populated on `ModelInfo` for programmatic inspection.
- `crates/codegen/pager/src/views/picker.rs` already gives the left label 100% of `content_width` when `right_label` is empty, so `Pick model` and `/model` rows automatically display clean `<provider>/<model>` entries with no wasted column or mid-word truncation.
