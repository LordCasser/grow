//! Display-refresh probe + motion cadence at TUI startup.
//!
//! Owns env cadence knobs, fail-closed probe planning (sync only when auto can
//! change a clock), paint-clock resolution, and the terminal + display-refresh
//! diagnostics `spawn_blocking`. Keeps the event loop free of this policy glue.

use std::time::Duration;

use toml::Value as TomlValue;

const DISPLAY_REFRESH_DEFAULT_CADENCE_MS: u64 = 16;

/// Inclusive bounds for motion cadence env knobs (`GROW_MIN_DRAW_MS`,
/// `GROW_SCROLL_CADENCE_MS`).
const CADENCE_ENV_MIN_MS: u64 = 1;
const CADENCE_ENV_MAX_MS: u64 = 100;

/// Paint clocks resolved once at startup (fixed for the event-loop lifetime).
#[derive(Debug, Clone, Copy)]
pub struct MotionClocks {
    pub min_draw_interval: Duration,
    pub scroll_cadence: Duration,
}

#[derive(Debug, Clone, Copy)]
struct DisplayRefreshPolicy {
    probe_enabled: bool,
    auto_cadence_enabled: bool,
}

#[derive(Debug, Clone, Copy)]
struct MotionCadence {
    min_draw_ms: u64,
    scroll_ms: u64,
    auto_applied: bool,
    reason: &'static str,
}

fn resolve_display_refresh(user: Option<&TomlValue>) -> DisplayRefreshPolicy {
    let ui = user.and_then(|v| v.get("ui"));
    let probe_enabled = config::env_bool("GROW_DISPLAY_REFRESH_PROBE")
        .or_else(|| ui.and_then(|u| u.get("display_refresh_probe"))?.as_bool())
        .unwrap_or(true);
    let auto_cadence_enabled = config::env_bool("GROW_DISPLAY_REFRESH_AUTO_CADENCE")
        .or_else(|| {
            ui.and_then(|u| u.get("display_refresh_auto_cadence"))?
                .as_bool()
        })
        .unwrap_or(true);
    DisplayRefreshPolicy {
        probe_enabled,
        auto_cadence_enabled,
    }
}

fn resolve_motion_cadence(
    policy: &DisplayRefreshPolicy,
    probe_hz: Option<u32>,
    min_draw_env: Option<u64>,
    scroll_env: Option<u64>,
) -> MotionCadence {
    if min_draw_env.is_some() && scroll_env.is_some() {
        return MotionCadence {
            min_draw_ms: min_draw_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            scroll_ms: scroll_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            auto_applied: false,
            reason: "env_override",
        };
    }
    if !policy.auto_cadence_enabled {
        return MotionCadence {
            min_draw_ms: min_draw_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            scroll_ms: scroll_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            auto_applied: false,
            reason: "auto_disabled",
        };
    }
    if !policy.probe_enabled {
        return MotionCadence {
            min_draw_ms: min_draw_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            scroll_ms: scroll_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            auto_applied: false,
            reason: "probe_disabled",
        };
    }
    match probe_hz {
        Some(hz) if hz > 60 => {
            let auto_ms = (1_000 / u64::from(hz)).clamp(4, DISPLAY_REFRESH_DEFAULT_CADENCE_MS);
            MotionCadence {
                min_draw_ms: min_draw_env.unwrap_or(auto_ms),
                scroll_ms: scroll_env.unwrap_or(auto_ms),
                auto_applied: true,
                reason: "high_refresh",
            }
        }
        Some(_) => MotionCadence {
            min_draw_ms: min_draw_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            scroll_ms: scroll_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            auto_applied: false,
            reason: "standard_refresh",
        },
        None => MotionCadence {
            min_draw_ms: min_draw_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            scroll_ms: scroll_env.unwrap_or(DISPLAY_REFRESH_DEFAULT_CADENCE_MS),
            auto_applied: false,
            reason: "probe_unavailable",
        },
    }
}

/// Pure parse for cadence ms: trim/empty/invalid → `default_ms`, clamp 1..=100.
fn parse_cadence_ms(raw: Option<&str>, default_ms: u64) -> u64 {
    raw.and_then(|v| {
        let t = v.trim();
        if t.is_empty() {
            None
        } else {
            t.parse::<u64>().ok()
        }
    })
    .unwrap_or(default_ms)
    .clamp(CADENCE_ENV_MIN_MS, CADENCE_ENV_MAX_MS)
}

/// Read a cadence env knob: `(set, ms)`.
fn cadence_ms_from_env(name: &str, default_ms: u64) -> (bool, u64) {
    match std::env::var(name) {
        Ok(raw) => (true, parse_cadence_ms(Some(&raw), default_ms)),
        Err(_) => (false, default_ms),
    }
}

enum ProbePlan {
    Disabled,
    Sync(crate::host::DisplayRefreshProbeResult),
    Async,
}

struct StartupTel {
    plan: ProbePlan,
    auto_cadence_enabled: bool,
    cadence: MotionCadence,
}

/// Resolve policy, pin motion clocks, and spawn terminal + display-refresh
/// diagnostics off the first-paint path.
pub fn start(user: Option<&TomlValue>) -> MotionClocks {
    let policy = resolve_display_refresh(user);
    let default_cadence_ms = DISPLAY_REFRESH_DEFAULT_CADENCE_MS;
    let (min_draw_env_set, min_draw_env_ms) =
        cadence_ms_from_env("GROW_MIN_DRAW_MS", default_cadence_ms);
    let (scroll_env_set, scroll_env_ms) =
        cadence_ms_from_env("GROW_SCROLL_CADENCE_MS", default_cadence_ms);
    let both_env_cadence = min_draw_env_set && scroll_env_set;
    let need_probe_for_cadence =
        policy.probe_enabled && policy.auto_cadence_enabled && !both_env_cadence;
    let plan = if !policy.probe_enabled {
        ProbePlan::Disabled
    } else if need_probe_for_cadence {
        ProbePlan::Sync(crate::host::probe_display_refresh())
    } else {
        ProbePlan::Async
    };
    let probe_hz = match &plan {
        ProbePlan::Sync(p) => p.hz,
        ProbePlan::Disabled | ProbePlan::Async => None,
    };
    let cadence = resolve_motion_cadence(
        &policy,
        probe_hz,
        min_draw_env_set.then_some(min_draw_env_ms),
        scroll_env_set.then_some(scroll_env_ms),
    );
    let clocks = MotionClocks {
        min_draw_interval: Duration::from_millis(cadence.min_draw_ms),
        scroll_cadence: Duration::from_millis(cadence.scroll_ms),
    };

    let tel = StartupTel {
        plan,
        auto_cadence_enabled: policy.auto_cadence_enabled,
        cadence,
    };
    spawn_terminal_and_display_refresh_diagnostics(tel);
    clocks
}

fn spawn_terminal_and_display_refresh_diagnostics(tel: StartupTel) {
    tokio::task::spawn_blocking(move || {
        let t = crate::terminal::terminal_context().diagnostics_snapshot();
        let _span = tracing::info_span!(
            "terminal.detect",
            terminal.brand = %t.brand,
            terminal.multiplexer = %t.multiplexer,
            terminal.is_ssh = t.is_ssh,
            terminal.is_byobu = t.is_byobu,
            terminal.tmux_version = %t.tmux_version,
            terminal.term_var = %t.term_var,
            terminal.xtversion = %t.xtversion,
            terminal.term_version = %t.term_version,
            terminal.term_version_source = %t.term_version_source,
        )
        .entered();
        tracing::info!("terminal environment detected");
        let t = crate::diagnostics::to_diagnostics_terminal(t);
        diagnostics::session_ctx::log_event(t.clone());

        let (outcome, hz, source, skip_reason, duration_ms) = match tel.plan {
            ProbePlan::Disabled => ("skipped", None, "none".into(), "disabled".into(), 0_u64),
            ProbePlan::Sync(p) => (
                p.outcome(),
                p.hz,
                p.source.to_string(),
                p.skip_reason.to_string(),
                p.duration_ms,
            ),
            ProbePlan::Async => {
                let p = crate::host::probe_display_refresh();
                (
                    p.outcome(),
                    p.hz,
                    p.source.to_string(),
                    p.skip_reason.to_string(),
                    p.duration_ms,
                )
            }
        };
        let c = tel.cadence;
        let duration_ms_i = duration_ms as i64;
        let min_draw_i = c.min_draw_ms as i64;
        let scroll_i = c.scroll_ms as i64;
        let hz_i = hz.map(i64::from);
        tracing::info!(
            outcome,
            hz = hz_i,
            source = %source,
            skip_reason = %skip_reason,
            duration_ms = duration_ms_i,
            auto_cadence_enabled = tel.auto_cadence_enabled,
            auto_cadence_applied = c.auto_applied,
            effective_min_draw_ms = min_draw_i,
            effective_scroll_cadence_ms = scroll_i,
            auto_cadence_reason = c.reason,
            "display refresh probed"
        );
        diagnostics::session_ctx::log_event(diagnostics::events::DisplayRefreshProbe {
            terminal: t,
            outcome: outcome.to_string(),
            hz: hz_i,
            source,
            skip_reason,
            duration_ms: duration_ms_i,
            auto_cadence_enabled: tel.auto_cadence_enabled,
            auto_cadence_applied: c.auto_applied,
            effective_min_draw_ms: min_draw_i,
            effective_scroll_cadence_ms: scroll_i,
            auto_cadence_reason: c.reason.to_string(),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cadence_ms_matrix() {
        assert_eq!(parse_cadence_ms(None, 16), 16, "unset → default");
        assert_eq!(parse_cadence_ms(Some(""), 16), 16, "empty → default");
        assert_eq!(parse_cadence_ms(Some("  "), 16), 16, "whitespace → default");
        assert_eq!(parse_cadence_ms(Some("nope"), 16), 16, "invalid → default");
        assert_eq!(parse_cadence_ms(Some("0"), 16), 1, "below min → clamp 1");
        assert_eq!(
            parse_cadence_ms(Some("101"), 16),
            100,
            "above max → clamp 100"
        );
        assert_eq!(parse_cadence_ms(Some("8"), 16), 8, "in range");
        assert_eq!(parse_cadence_ms(Some(" 8 "), 16), 8, "trim + in range");
        assert_eq!(parse_cadence_ms(Some("1"), 16), 1, "min inclusive");
        assert_eq!(parse_cadence_ms(Some("100"), 16), 100, "max inclusive");
    }
}
