//! Model state — tracks available models and current selection.

use grow_runtime::ReasoningEffort;
use grow_runtime::config::parse_reasoning_effort;
use grow_runtime::types::{ModelId, ModelInfo, ReasoningEffortOption, SessionModelState};
use indexmap::IndexMap;

fn capitalize_ascii(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Parse default `reasoningEffort` from a model's `meta` map (if present).
pub(crate) fn parse_reasoning_effort_meta(
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<ReasoningEffort> {
    let m = meta?;
    if let Some(raw) = m.get("reasoningEffort").and_then(|v| v.as_str())
        && let Some(effort) = parse_reasoning_effort(raw)
    {
        return Some(effort);
    }
    if let Some(arr) = m.get("reasoningEfforts").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(obj) = item.as_object()
                && obj.get("default").and_then(|v| v.as_bool()) == Some(true)
                && let Some(val) = obj
                    .get("value")
                    .or_else(|| obj.get("effort"))
                    .and_then(|v| v.as_str())
                && let Some(effort) = parse_reasoning_effort(val)
            {
                return Some(effort);
            }
        }
    }
    None
}

/// Parse `reasoningEfforts` menu from a model's `meta` map (if present and non-empty).
pub(crate) fn parse_reasoning_efforts_meta(
    meta: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<Vec<ReasoningEffortOption>> {
    let arr = meta?.get("reasoningEfforts")?.as_array()?;
    if arr.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(s) = item.as_str() {
            let effort = parse_reasoning_effort(s)?;
            let id = effort.to_string();
            out.push(ReasoningEffortOption {
                label: capitalize_ascii(&id),
                id,
                effort,
            });
        } else if let Some(obj) = item.as_object() {
            let val_str = obj
                .get("value")
                .or_else(|| obj.get("effort"))
                .and_then(|v| v.as_str())?;
            let effort = parse_reasoning_effort(val_str)?;
            let id = obj
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(val_str)
                .to_string();
            let label = obj
                .get("label")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| capitalize_ascii(&id));
            out.push(ReasoningEffortOption { id, label, effort });
        } else {
            return None;
        }
    }
    Some(out)
}

/// Extract the selectable reasoning-effort menu for `info` from typed fields or `meta`.
pub(crate) fn model_reasoning_efforts(info: &ModelInfo) -> Option<Vec<ReasoningEffortOption>> {
    if !info.reasoning_efforts.is_empty() {
        return Some(info.reasoning_efforts.clone());
    }
    parse_reasoning_efforts_meta(info.meta.as_ref())
}

/// Why an effort token could not be applied to a model. Shared by every effort
/// surface (`/effort`, the CLI deferred switch, and headless) so they classify
/// the same input identically and differ only in how they surface the error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EffortTokenError {
    /// The target model does not publish a reasoning-effort menu.
    Unsupported,
    /// The token is neither a menu id nor a canonical value offered by this
    /// model's menu. `offered` is the model-specific list of option ids the
    /// user can type (never a hardcoded global set — so we do not advertise
    /// `none`/`minimal` when the model does not offer them).
    UnknownToken { token: String, offered: Vec<String> },
    /// No active model to resolve the effort against.
    NoActiveModel,
}

impl EffortTokenError {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Unsupported => "current model does not support reasoning effort".to_string(),
            Self::UnknownToken { token, offered } => {
                if offered.is_empty() {
                    format!(
                        "unknown effort level '{token}'; this model has no selectable effort levels"
                    )
                } else {
                    format!(
                        "unknown effort level '{token}'; use one of: {}",
                        offered.join(", ")
                    )
                }
            }
            Self::NoActiveModel => "no active model to apply effort to".to_string(),
        }
    }
}

/// Per-agent model state.
#[derive(Debug, Clone, Default)]
pub struct ModelState {
    pub available: IndexMap<ModelId, ModelInfo>,
    pub current: Option<ModelId>,
    pub reasoning_effort: Option<ReasoningEffort>,
    /// External override for the context window size (tokens).
    /// When set, `get_context_window()` returns this instead of
    /// reading from the current model's metadata. Used for subagent
    /// views where SubagentProgress reports the actual window size.
    context_window_override: Option<u64>,
}

impl ModelState {
    pub fn is_empty(&self) -> bool {
        self.available.is_empty()
    }

    /// Display name for the current model.
    pub fn current_model_name(&self) -> Option<String> {
        let current = self.current.as_ref()?;
        if let Some(model_info) = self.available.get(current) {
            Some(model_info.name.clone())
        } else {
            Some(current.0.to_string())
        }
    }

    /// Prompt footer label for the active route. The compact mode preserves
    /// the catalog display name; the full mode uses its canonical route ID.
    pub fn prompt_label(&self, show_provider: bool) -> Option<String> {
        let model = if show_provider {
            self.current_model_id_str()?.to_owned()
        } else {
            self.current_model_name()?
        };
        Some(match self.reasoning_effort {
            Some(effort) => format!("{model} ({effort})"),
            None => model,
        })
    }

    /// Machine-readable model ID string for the current model (e.g. "grow-4.5").
    pub fn current_model_id_str(&self) -> Option<&str> {
        Some(self.current.as_ref()?.0.as_ref())
    }

    /// Total context window tokens for the current model (if available).
    fn current_context_window_tokens(&self) -> Option<u64> {
        let info = self.available.get(self.current.as_ref()?)?;
        info.context_window.or_else(|| {
            info.meta
                .as_ref()?
                .get("totalContextTokens")
                .and_then(|value| match value {
                    serde_json::Value::Number(number) => number.as_u64(),
                    _ => None,
                })
        })
    }

    /// Whether the current model accepts image input.
    pub fn current_model_accepts_images(&self) -> bool {
        let Some(info) = self.current.as_ref().and_then(|id| self.available.get(id)) else {
            return true;
        };
        if let Some(meta) = info.meta.as_ref() {
            if let Some(accepts) = meta.get("acceptsImages").and_then(|v| v.as_bool()) {
                return accepts;
            }
            if let Some(modalities) = meta.get("inputModalities").and_then(|v| v.as_array()) {
                return modalities
                    .iter()
                    .any(|m| m.as_str().is_some_and(|s| s.eq_ignore_ascii_case("image")));
            }
        }
        info.accepts_images
    }

    /// Get the effective context window size (tokens).
    pub fn get_context_window(&self) -> Option<u64> {
        self.context_window_override
            .or_else(|| self.current_context_window_tokens())
    }

    /// Override the context window size.
    pub fn override_context_window(&mut self, tokens: u64) {
        self.context_window_override = Some(tokens);
    }

    /// Replace the available models, preserving current selection if still valid.
    pub fn update_catalog(
        &mut self,
        new_available: IndexMap<ModelId, ModelInfo>,
        fallback_current: Option<ModelId>,
    ) {
        let previous_current_model = self.current.clone();
        self.available = new_available;
        if let Some(ref id) = self.current {
            if !self.available.contains_key(id) {
                self.current = fallback_current;
            }
        } else {
            self.current = fallback_current;
        }
        if self.current != previous_current_model {
            self.reasoning_effort = self
                .current
                .as_ref()
                .and_then(|id| self.available.get(id))
                .and_then(|info| parse_reasoning_effort_meta(info.meta.as_ref()));
        }
    }

    /// Set the current model and resolve reasoning effort from catalog meta.
    pub fn set_current(&mut self, model_id: ModelId, effort_override: Option<ReasoningEffort>) {
        self.current = Some(model_id.clone());
        self.reasoning_effort = effort_override.or_else(|| {
            self.available
                .get(&model_id)
                .and_then(|info| parse_reasoning_effort_meta(info.meta.as_ref()))
        });
    }

    /// The reasoning-effort menu for the current model.
    pub fn reasoning_effort_options(&self) -> Vec<ReasoningEffortOption> {
        match self.current.as_ref() {
            Some(id) => self.reasoning_effort_options_for(id),
            None => Vec::new(),
        }
    }

    /// Return the next configured reasoning-effort value for the current model.
    pub fn next_reasoning_effort(&self) -> Option<ReasoningEffort> {
        let options = self.reasoning_effort_options();
        let next_index = self
            .reasoning_effort
            .and_then(|current| options.iter().position(|option| option.effort == current))
            .map_or(0, |index| (index + 1) % options.len());
        options.get(next_index).map(|option| option.effort)
    }

    /// Menu for a specific catalog model id (used by `/model`'s effort phase).
    pub(crate) fn reasoning_effort_options_for(&self, id: &ModelId) -> Vec<ReasoningEffortOption> {
        let Some(info) = self.available.get(id) else {
            return Vec::new();
        };
        model_reasoning_efforts(info).unwrap_or_default()
    }

    /// Map a typed/selected effort token to its canonical value for the current model.
    pub fn resolve_effort_token(&self, token: &str) -> Option<ReasoningEffort> {
        match self.current.as_ref() {
            Some(id) => self.resolve_effort_token_for(id, token),
            None => parse_reasoning_effort(token),
        }
    }

    /// [`Self::resolve_effort_token`] scoped to a specific catalog model id.
    pub(crate) fn resolve_effort_token_for(
        &self,
        id: &ModelId,
        token: &str,
    ) -> Option<ReasoningEffort> {
        let options = self.reasoning_effort_options_for(id);
        if let Some(option) = options
            .iter()
            .find(|opt| opt.id.eq_ignore_ascii_case(token))
        {
            return Some(option.effort);
        }
        let parsed = parse_reasoning_effort(token)?;
        options
            .iter()
            .find(|opt| opt.effort == parsed)
            .map(|o| o.effort)
    }

    /// Canonical effort-token policy: require a published menu, then resolve the token.
    pub(crate) fn resolve_effort_for_model(
        &self,
        id: &ModelId,
        token: &str,
    ) -> Result<ReasoningEffort, EffortTokenError> {
        let supports = self
            .available
            .get(id)
            .and_then(model_reasoning_efforts)
            .is_some();
        if !supports {
            return Err(EffortTokenError::Unsupported);
        }
        self.resolve_effort_token_for(id, token)
            .ok_or_else(|| EffortTokenError::UnknownToken {
                token: token.to_string(),
                offered: self
                    .reasoning_effort_options_for(id)
                    .into_iter()
                    .map(|opt| opt.id)
                    .collect(),
            })
    }

    /// Resolve a user-supplied catalog id (`provider/model`) case-insensitively.
    pub fn resolve_by_id(&self, query: &str) -> Option<ModelId> {
        self.available.iter().find_map(|(id, _)| {
            if id.0.as_ref().eq_ignore_ascii_case(query) {
                Some(id.clone())
            } else {
                None
            }
        })
    }

    /// Catalog id string for UI labels (`provider/model`).
    pub fn display_name_for(&self, id: &ModelId) -> String {
        id.0.to_string()
    }

    /// Cycle to the next model.
    pub fn next_model(&self) -> Option<ModelId> {
        if self.available.is_empty() {
            None
        } else if let Some(ref current) = self.current {
            let idx = self.available.get_index_of(current)?;
            let idx = (idx + 1) % self.available.len();
            Some(self.available.get_index(idx)?.0.clone())
        } else {
            Some(self.available.first()?.0.clone())
        }
    }
}

impl From<Option<SessionModelState>> for ModelState {
    fn from(state: Option<SessionModelState>) -> Self {
        state
            .map(|state| {
                let mut models = IndexMap::new();
                for model in state.available_models {
                    models.insert(model.model_id.clone(), model);
                }
                let current_model = models
                    .contains_key(&state.current_model_id)
                    .then_some(state.current_model_id);
                let reasoning_effort = state.current_effort.or_else(|| {
                    current_model
                        .as_ref()
                        .and_then(|id| models.get(id))
                        .and_then(|info| parse_reasoning_effort_meta(info.meta.as_ref()))
                });
                Self {
                    available: models,
                    current: current_model,
                    reasoning_effort,
                    context_window_override: None,
                }
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn sample_models() -> ModelState {
        let mut state = ModelState::default();
        let id_a = ModelId::new(Arc::from("model-a"));
        let id_b = ModelId::new(Arc::from("model-b"));
        state
            .available
            .insert(id_a.clone(), ModelInfo::new(id_a.clone(), "Model A"));
        state
            .available
            .insert(id_b.clone(), ModelInfo::new(id_b.clone(), "Model B"));
        state.current = Some(id_a);
        state
    }

    #[test]
    fn test_current_model_name() {
        let state = sample_models();
        assert_eq!(state.current_model_name(), Some("Model A".to_string()));
    }

    #[test]
    fn prompt_label_chooses_display_name_or_canonical_route_with_same_effort() {
        let mut state = ModelState::default();
        let id = ModelId::new("bigmodel/glm-5.3");
        state
            .available
            .insert(id.clone(), ModelInfo::new(id.clone(), "GLM-5.3"));
        state.current = Some(id);
        state.reasoning_effort = Some(ReasoningEffort::Max);
        assert_eq!(state.prompt_label(false).as_deref(), Some("GLM-5.3 (max)"));
        assert_eq!(
            state.prompt_label(true).as_deref(),
            Some("bigmodel/glm-5.3 (max)")
        );
        state.reasoning_effort = None;
        assert_eq!(state.prompt_label(false).as_deref(), Some("GLM-5.3"));
    }

    #[test]
    fn test_next_model_cycles() {
        let state = sample_models();
        let next = state.next_model().unwrap();
        assert_eq!(next.0.as_ref(), "model-b");
    }

    #[test]
    fn test_next_model_wraps() {
        let mut state = sample_models();
        state.current = Some(ModelId::new(Arc::from("model-b")));
        let next = state.next_model().unwrap();
        assert_eq!(next.0.as_ref(), "model-a");
    }

    #[test]
    fn test_empty_state() {
        let state = ModelState::default();
        assert!(state.is_empty());
        assert!(state.current_model_name().is_none());
        assert!(state.next_model().is_none());
    }

    fn model_with_effort(id: &str, name: &str, effort: &str) -> ModelInfo {
        let mut info = ModelInfo::new(ModelId::new(Arc::from(id)), name.to_string());
        info.meta = serde_json::json!({
            "reasoningEffort": effort,
            "reasoningEfforts": [
                { "value": "low", "label": "Low" },
                { "value": "high", "label": "High" },
                { "value": "xhigh", "label": "Xhigh" },
            ],
        })
        .as_object()
        .cloned();
        info
    }

    #[test]
    fn update_catalog_preserves_user_effort_when_model_unchanged() {
        let id = ModelId::new(Arc::from("grow-build"));
        let mut state = ModelState::default();
        state
            .available
            .insert(id.clone(), model_with_effort("grow-build", "Grow", "high"));
        state.set_current(id.clone(), Some(ReasoningEffort::Xhigh));
        assert_eq!(state.reasoning_effort, Some(ReasoningEffort::Xhigh));

        let mut refreshed = IndexMap::new();
        refreshed.insert(id.clone(), model_with_effort("grow-build", "Grow", "high"));
        state.update_catalog(refreshed, Some(id.clone()));

        assert_eq!(
            state.reasoning_effort,
            Some(ReasoningEffort::Xhigh),
            "catalog refresh must not clobber a user-set per-session effort"
        );
    }

    #[test]
    fn update_catalog_rederives_effort_when_current_model_changes() {
        let id_a = ModelId::new(Arc::from("model-a"));
        let mut state = ModelState::default();
        state.available.insert(
            id_a.clone(),
            model_with_effort("model-a", "Model A", "high"),
        );
        state.set_current(id_a.clone(), Some(ReasoningEffort::Xhigh));

        let id_b = ModelId::new(Arc::from("model-b"));
        let mut refreshed = IndexMap::new();
        refreshed.insert(id_b.clone(), model_with_effort("model-b", "Model B", "low"));
        state.update_catalog(refreshed, Some(id_b.clone()));

        assert_eq!(state.current, Some(id_b));
        assert_eq!(state.reasoning_effort, Some(ReasoningEffort::Low));
    }

    fn state_with_meta(meta: Option<serde_json::Value>) -> ModelState {
        let id = ModelId::new(Arc::from("m"));
        let mut state = ModelState::default();
        let mut info = ModelInfo::new(id.clone(), "M".to_string());
        info.meta = meta.and_then(|v| v.as_object().cloned());
        state.available.insert(id.clone(), info);
        state.current = Some(id);
        state
    }

    #[test]
    fn accepts_images_defaults_true_when_meta_absent() {
        assert!(ModelState::default().current_model_accepts_images());
        assert!(state_with_meta(None).current_model_accepts_images());
        assert!(
            state_with_meta(Some(serde_json::json!({ "totalContextTokens": 256000 })))
                .current_model_accepts_images()
        );
    }

    #[test]
    fn reasoning_effort_options_renders_server_list() {
        let state = state_with_meta(Some(serde_json::json!({
            "reasoningEfforts": [
                { "id": "balanced", "value": "medium", "label": "Balanced" },
                { "id": "deep", "value": "xhigh", "label": "Deep" },
            ],
        })));
        let opts = state.reasoning_effort_options();
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0].label, "Balanced");
        assert_eq!(opts[0].effort, ReasoningEffort::Medium);
        assert_eq!(opts[1].id, "deep");
    }

    #[test]
    fn next_reasoning_effort_follows_declared_order_and_wraps() {
        let mut state = state_with_meta(Some(serde_json::json!({
            "reasoningEfforts": [
                { "value": "high", "label": "High" },
                { "value": "max", "label": "Max" },
            ],
        })));

        state.reasoning_effort = None;
        assert_eq!(state.next_reasoning_effort(), Some(ReasoningEffort::High));
        state.reasoning_effort = Some(ReasoningEffort::High);
        assert_eq!(state.next_reasoning_effort(), Some(ReasoningEffort::Max));
        state.reasoning_effort = Some(ReasoningEffort::Max);
        assert_eq!(state.next_reasoning_effort(), Some(ReasoningEffort::High));
    }

    #[test]
    fn next_reasoning_effort_is_absent_when_model_does_not_support_it() {
        assert_eq!(ModelState::default().next_reasoning_effort(), None);
        assert_eq!(state_with_meta(None).next_reasoning_effort(), None);
    }

    #[test]
    fn reasoning_effort_options_are_derived_from_the_menu() {
        assert!(ModelState::default().reasoning_effort_options().is_empty());
        let state = state_with_meta(Some(serde_json::json!({
            "reasoningEfforts": [{ "value": "high" }],
        })));
        assert_eq!(state.reasoning_effort_options().len(), 1);
    }

    #[test]
    fn removed_support_flag_does_not_create_a_menu() {
        let state = state_with_meta(Some(serde_json::json!({
            "supportsReasoningEffort": true,
        })));
        assert!(state.reasoning_effort_options().is_empty());
    }

    #[test]
    fn reasoning_effort_options_rejects_empty_or_invalid_menus() {
        for meta in [
            serde_json::json!({ "reasoningEfforts": [] }),
            serde_json::json!({
                "reasoningEfforts": [{ "value": "quantum" }],
            }),
        ] {
            assert!(
                state_with_meta(Some(meta.clone()))
                    .reasoning_effort_options()
                    .is_empty(),
                "for meta {meta}"
            );
        }
    }

    #[test]
    fn resolve_effort_token_maps_remap_id_to_canonical_value() {
        let state = state_with_meta(Some(serde_json::json!({
            "reasoningEfforts": [
                { "id": "deep", "value": "xhigh", "label": "Deep" },
                { "id": "high", "value": "high", "label": "High" },
            ],
        })));
        assert_eq!(
            state.resolve_effort_token("deep"),
            Some(ReasoningEffort::Xhigh)
        );
        assert_eq!(
            state.resolve_effort_token("DEEP"),
            Some(ReasoningEffort::Xhigh)
        );
        assert_eq!(
            state.resolve_effort_token("high"),
            Some(ReasoningEffort::High)
        );
        assert!(state.resolve_effort_token("minimal").is_none());
        assert!(state.resolve_effort_token("none").is_none());
        assert!(state.resolve_effort_token("bogus").is_none());
    }

    #[test]
    fn resolve_effort_token_accepts_none_only_when_menu_offers_it() {
        let with_none = state_with_meta(Some(serde_json::json!({
            "reasoningEfforts": [
                { "value": "none", "label": "None", "default": true },
                { "value": "high", "label": "High" },
            ],
        })));
        assert_eq!(
            with_none.resolve_effort_token("none"),
            Some(ReasoningEffort::None)
        );

        let without_none = state_with_meta(Some(serde_json::json!({
            "reasoningEfforts": [
                { "value": "high", "label": "High", "default": true },
                { "value": "low", "label": "Low" },
            ],
        })));
        assert!(without_none.resolve_effort_token("none").is_none());
        let err = without_none
            .resolve_effort_for_model(without_none.current.as_ref().unwrap(), "none")
            .unwrap_err();
        assert_eq!(
            err,
            EffortTokenError::UnknownToken {
                token: "none".to_string(),
                offered: vec!["high".to_string(), "low".to_string()],
            }
        );
        let msg = err.message();
        assert!(msg.contains("use one of: high, low"), "msg={msg}");
        let offered_half = msg
            .split_once("; ")
            .map(|(_, rest)| rest)
            .expect("message should have '; ' separator");
        assert!(
            !offered_half.contains("none"),
            "must not advertise blocked level: {msg}"
        );
        assert!(
            !offered_half.contains("minimal"),
            "must not advertise blocked level: {msg}"
        );
        assert!(
            !msg.contains("unset"),
            "unset is log-only, not a user token: {msg}"
        );
    }

    #[test]
    fn accepts_images_honors_explicit_meta() {
        assert!(
            !state_with_meta(Some(serde_json::json!({ "acceptsImages": false })))
                .current_model_accepts_images()
        );
        assert!(
            state_with_meta(Some(serde_json::json!({ "acceptsImages": true })))
                .current_model_accepts_images()
        );
        assert!(
            state_with_meta(Some(
                serde_json::json!({ "inputModalities": ["text", "image"] })
            ))
            .current_model_accepts_images()
        );
        assert!(
            !state_with_meta(Some(serde_json::json!({ "inputModalities": ["text"] })))
                .current_model_accepts_images()
        );
    }
}
