//! Mirror types for the leader "session roster" wire format.
//!
//! The leader process hosts session actors and exposes a roster API the
//! pager consumes in leader mode (FleetView dashboard):
//!
//! - Request/response `grow/sessions/list` → [`RosterListResponse`].
//! - Broadcast notification `grow/sessions/changed` → [`RosterChanged`].
//!
//! These structs mirror the producer-side wire format (camelCase JSON,
//! snake_case activity enum). They are deserialize-only — the pager never
//! produces them.

use serde::Deserialize;

/// Coarse activity state for a roster entry. Wire format is snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RosterActivity {
    Working,
    Idle,
    NeedsInput,
    Dormant,
    Completed,
    Dead,
}

/// Origin of a roster entry (local leader vs. a remote host). We don't
/// render origin yet, but must parse it without failing.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RosterOrigin {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub host: Option<String>,
}

/// A single session in the leader roster.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RosterEntry {
    pub session_id: String,
    #[serde(default)]
    pub title: Option<String>,
    pub cwd: String,
    #[serde(default)]
    pub is_worktree: bool,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub permission_mode: diagnostics::enums::PermissionMode,
    pub activity: RosterActivity,
    #[serde(default)]
    pub resident: bool,
    #[serde(default)]
    pub last_change_unix_ms: i64,
    #[serde(default)]
    pub origin: RosterOrigin,
}

/// Response to `grow/sessions/list`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RosterListResponse {
    #[serde(default)]
    pub sessions: Vec<RosterEntry>,
}

/// Broadcast payload for `grow/sessions/changed`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RosterChanged {
    #[serde(default)]
    pub upserted: Vec<RosterEntry>,
    #[serde(default)]
    pub removed: Vec<String>,
}

/// Parse an `grow/sessions/list` ext-response body into a [`RosterListResponse`].
///
/// The agent serializes the response through
/// `ExtMethodResult::success(..).to_ext_response()` (see
/// `shell/src/agent/handlers/session.rs::handle_roster_list`), which
/// wraps the payload in a JSON-RPC-style `{ "result": { "sessions": [...] } }`
/// envelope. A bare `{ "sessions": [...] }` body (no envelope) is tolerated too.
///
/// We MUST unwrap `result` *first*: [`RosterListResponse::sessions`] is
/// `#[serde(default)]` and the struct does not deny unknown fields, so a direct
/// `serde_json::from_str::<RosterListResponse>` on the wrapped body would
/// silently *succeed* with an empty roster (it never finds a top-level
/// `sessions` key, so it defaults to `[]` and ignores the unknown `result`
/// key). That was the original bug: the poll returned an empty roster on every
/// tick and — because [`crate::app::actions::TaskResult::RosterLoaded`] replaces
/// `leader_roster` wholesale — also clobbered any entry delivered by the
/// `grow/sessions/changed` broadcast. Mirrors how `Effect::FetchSessionList`
/// unwraps `result` for `grow/session/list`.
pub fn parse_roster_list_response(body: &str) -> Option<RosterListResponse> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let payload = value.get("result").unwrap_or(&value);
    serde_json::from_value::<RosterListResponse>(payload.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry_json() -> serde_json::Value {
        serde_json::json!({
            "sessionId": "sess-abc",
            "title": "Fix the roster",
            "cwd": "/repo/worktree",
            "isWorktree": true,
            "modelId": "grow-4",
            "reasoningEffort": null,
            "permissionMode": "always_approve",
            "activity": "working",
            "resident": true,
            "lastChangeUnixMs": 1_725_000_000_123_i64,
            "origin": { "kind": "local" }
        })
    }

    #[test]
    fn roster_list_response_survives_result_envelope() {
        let envelope = serde_json::json!({
            "result": {
                "sessions": [sample_entry_json()]
            }
        });
        let body = serde_json::to_string(&envelope).expect("serialize envelope");

        let naive: RosterListResponse =
            serde_json::from_str(&body).expect("naive parse succeeds (that is the trap)");
        assert!(
            naive.sessions.is_empty(),
            "naive direct parse silently drops sessions from the envelope"
        );

        let parsed = parse_roster_list_response(&body).expect("fixed parser must parse");
        assert_eq!(
            parsed.sessions.len(),
            1,
            "session must survive the `result` envelope"
        );
        let e = &parsed.sessions[0];
        assert_eq!(e.session_id, "sess-abc");
        assert_eq!(e.title.as_deref(), Some("Fix the roster"));
        assert_eq!(e.cwd, "/repo/worktree");
        assert!(e.is_worktree);
        assert_eq!(e.model_id.as_deref(), Some("grow-4"));
        assert_eq!(
            e.permission_mode,
            diagnostics::enums::PermissionMode::AlwaysApprove
        );
        assert_eq!(e.activity, RosterActivity::Working);
        assert!(e.resident);
        assert_eq!(e.last_change_unix_ms, 1_725_000_000_123);
        assert_eq!(e.origin.kind, "local");
    }

    #[test]
    fn roster_list_response_parses_bare_body() {
        let body = r#"{"sessions":[{"sessionId":"s1","cwd":"/x","isWorktree":false,"permissionMode":"ask","activity":"idle","resident":true,"lastChangeUnixMs":7,"origin":{"kind":"local"}}]}"#;
        let parsed = parse_roster_list_response(body).expect("bare body parses");
        assert_eq!(parsed.sessions.len(), 1);
        assert_eq!(parsed.sessions[0].session_id, "s1");
    }

    #[test]
    fn roster_changed_round_trips() {
        let payload = serde_json::json!({
            "upserted": [sample_entry_json()],
            "removed": ["sess-gone"]
        });
        let params = serde_json::to_string(&payload).expect("serialize RosterChanged");

        let parsed: RosterChanged =
            serde_json::from_str(&params).expect("pager parses the broadcast params");
        assert_eq!(parsed.upserted.len(), 1, "upserted entry must survive");
        assert_eq!(parsed.upserted[0].session_id, "sess-abc");
        assert_eq!(parsed.upserted[0].activity, RosterActivity::Working);
        assert_eq!(parsed.removed, vec!["sess-gone".to_string()]);
    }
}
