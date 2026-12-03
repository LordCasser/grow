//! Shared reasoning-effort dropdown levels for `/model` and `/effort`.

use grow_runtime::ReasoningEffort;
use grow_runtime::types::ReasoningEffortOption;

use crate::slash::command::ArgItem;

/// Build effort rows for autocomplete from a per-model option list.
pub(crate) fn build_effort_arg_items(
    options: &[ReasoningEffortOption],
    current_effort: Option<ReasoningEffort>,
    mark_active: bool,
    insert_text_for: impl Fn(&ReasoningEffortOption) -> String,
) -> Vec<ArgItem> {
    options
        .iter()
        .enumerate()
        .map(|(idx, option)| {
            let active = mark_active && current_effort == Some(option.effort);
            let active_suffix = if active { " (active)" } else { "" };
            let insert_text = insert_text_for(option);
            let sort_prefix = char::from(b'a' + idx as u8);
            ArgItem {
                display: format!("{}{active_suffix}", option.label),
                match_text: format!("{sort_prefix} {insert_text}"),
                insert_text,
                description: String::new(),
            }
        })
        .collect()
}
