//! Application entry point and terminal management.
//!
//! Submodule overview:
//! - [`actions`] — Action, Effect, TaskResult enums
//! - [`session`] — AgentSession, AgentId, TurnState (business types)
//! - [`agent_view`] — AgentView (per-agent view-model: input + draw)
//! - [`root`] — AppView and root dispatch/effects/event loop
//! - [`runtime_handler`] — In-process `grow_runtime::RuntimeEvent` routing
//! - [`session::activity`] — Session activity projections

pub mod actions;
pub mod agent_view;
pub mod bundle;
pub mod cli;
mod csi_filter;
mod display_refresh_startup;
pub mod doctor;
pub(crate) mod external_editor;
pub(crate) mod external_pager;
mod reader_thread;
pub mod root;
pub mod roster;
pub(crate) mod runtime_handler;
pub(crate) mod screen_mode_relaunch;
pub mod session;
pub mod session_startup;
pub(crate) mod session_title_resolve;
pub(crate) mod setting_persistence;
pub mod signal_handler;
pub mod status_blocks;
pub mod subagent;
pub(crate) mod transcript_file_writes;
mod xt_filter;

pub use crate::link_opener;
pub use crate::render::draw::PagerTerminal;
pub(crate) use crate::terminal::kitty_flags_pushed;
pub use cli::{Command, OutputFormat, PagerArgs, WrapArgs};

use client_support::stderr::with_locked_stderr;
use crossterm::cursor::{self, SetCursorStyle};
use crossterm::event;
use crossterm::execute;
use crossterm::terminal::{
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, SetTitle,
};
use grow_runtime::{PermissionMode, RuntimeConfig, RuntimeController};
use ratatui::backend::CrosstermBackend;
use std::io::{self, IsTerminal, Write};
use std::panic;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Tracks whether mouse capture is currently active in production.
///
/// Production lifecycle paths (`init_terminal`, `emit_terminal_teardown_sequences`
/// on its spawned teardown thread, and panic/signal hooks) use this process-wide
/// atomic directly. Dispatch and unit tests use [`mouse_capture_enabled`] and
/// [`set_mouse_capture_enabled`], which isolate state per thread under
/// `#[cfg(test)]` (mirroring [`MINIMAL_MODE_ACTIVE_TEST`]) so parallel unit tests
/// never contend on global atomic state.
static MOUSE_CAPTURE_ENABLED: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static MOUSE_CAPTURE_ENABLED_TEST: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

pub(crate) fn mouse_capture_enabled() -> bool {
    #[cfg(test)]
    if let Some(value) = MOUSE_CAPTURE_ENABLED_TEST.with(std::cell::Cell::get) {
        return value;
    }
    MOUSE_CAPTURE_ENABLED.load(Ordering::Acquire)
}

pub(crate) fn set_mouse_capture_enabled(on: bool) {
    // Unit tests run in parallel threads; keep writes scoped to the calling
    // test thread so unrelated tests never observe or race on a temporary toggle,
    // while production builds write straight to the process-wide atomic read by
    // cross-thread teardown and panic/signal hooks.
    #[cfg(test)]
    {
        MOUSE_CAPTURE_ENABLED_TEST.with(|slot| slot.set(Some(on)));
    }
    #[cfg(not(test))]
    {
        MOUSE_CAPTURE_ENABLED.store(on, Ordering::Release);
    }
}

#[cfg(test)]
pub(crate) fn clear_mouse_capture_enabled_for_test() {
    MOUSE_CAPTURE_ENABLED_TEST.with(|slot| slot.set(None));
}

/// Whether minimal was auto-selected solely because the terminal leaks mouse
/// reports as raw text (JediTerm/Windows) and the user expressed no preference.
static MINIMAL_AUTO_SET_FOR_MOUSE_LEAK: AtomicBool = AtomicBool::new(false);

pub fn minimal_auto_set_for_mouse_leak() -> bool {
    MINIMAL_AUTO_SET_FOR_MOUSE_LEAK.load(Ordering::Acquire)
}

/// Set after a `/minimal` re-exec that actually stayed minimal (idle-status cue).
static MINIMAL_SHOW_SWITCH_BACK_TO_FULLSCREEN: AtomicBool = AtomicBool::new(false);

pub fn minimal_show_switch_back_to_fullscreen() -> bool {
    MINIMAL_SHOW_SWITCH_BACK_TO_FULLSCREEN.load(Ordering::Acquire)
}

#[cfg(any(test, feature = "test-support"))]
pub fn set_minimal_show_switch_back_to_fullscreen_for_test(on: bool) {
    MINIMAL_SHOW_SWITCH_BACK_TO_FULLSCREEN.store(on, Ordering::Release);
}

pub(crate) static CURSOR_STYLE_FORCED: AtomicBool = AtomicBool::new(false);

static MINIMAL_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static MINIMAL_MODE_ACTIVE_TEST: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

pub(crate) fn minimal_mode_active() -> bool {
    #[cfg(test)]
    if let Some(value) = MINIMAL_MODE_ACTIVE_TEST.with(std::cell::Cell::get) {
        return value;
    }
    MINIMAL_MODE_ACTIVE.load(Ordering::Acquire)
}

#[cfg(test)]
pub(crate) fn set_minimal_mode_active_for_test(on: bool) {
    // Unit tests run in parallel threads; keep this override scoped to the
    // calling test thread so unrelated tests never observe a temporary mode.
    MINIMAL_MODE_ACTIVE_TEST.with(|slot| slot.set(Some(on)));
}

pub(crate) fn esc_cancels_turn(is_minimal: bool, vim_mode: bool) -> bool {
    is_minimal || !vim_mode
}

pub(crate) static MOUSE_REPORTING_TOGGLE_ENABLED: AtomicBool = AtomicBool::new(false);

pub(crate) fn mouse_reporting_toggle_enabled() -> bool {
    MOUSE_REPORTING_TOGGLE_ENABLED.load(Ordering::Acquire)
}

pub(crate) const MOUSE_OFF_HINT: &str =
    "/toggle-mouse-reporting to enable mouse reporting and restore TUI features";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScreenMode {
    Fullscreen,
    Inline,
    Minimal,
}

impl ScreenMode {
    pub(crate) fn is_fullscreen(self) -> bool {
        matches!(self, Self::Fullscreen)
    }

    pub(crate) fn is_minimal(self) -> bool {
        matches!(self, Self::Minimal)
    }
}

fn supports_sampling_attempt_lifecycle(screen_mode: ScreenMode) -> bool {
    match screen_mode {
        ScreenMode::Fullscreen | ScreenMode::Inline => true,
        ScreenMode::Minimal => false,
    }
}

fn apply_screen_mode_globals(screen_mode: ScreenMode) {
    let minimal = screen_mode.is_minimal();
    MINIMAL_MODE_ACTIVE.store(minimal, Ordering::Release);
    crate::terminal::image::set_inline_overlay_force_off(minimal);
    crate::views::modal_window::set_embedded(minimal);
    crate::render::scrollbar::set_scrollbars_hidden(minimal);
    crate::theme::cache::set_terminal_native_lock(minimal);
}

fn engage_startup_theme(screen_mode: ScreenMode, raw_config: &toml::Value) {
    if screen_mode.is_minimal() {
        crate::theme::cache::set_terminal_native_lock(true);
    } else {
        let initial_theme = crate::theme::cache::resolve_initial_theme_from(raw_config);
        crate::theme::cache::set(initial_theme);
    }
}

fn finish_theme_after_probe(
    requested_minimal: bool,
    effective_mode: ScreenMode,
    raw_config: &toml::Value,
) {
    if requested_minimal && !effective_mode.is_minimal() {
        let late_theme = crate::theme::cache::resolve_initial_theme_no_osc11_from(raw_config);
        crate::theme::cache::set(late_theme);
        crate::theme::apply_cursor_color();
        tracing::info!(?late_theme, "minimal downgrade: resolved regular theme");
    }
}

pub(crate) struct ExitInfo {
    pub session_id: String,
    pub minimal: bool,
    pub summary: Option<ExitSummary>,
}

pub(crate) struct ExitSummary {
    pub title: String,
    pub last_prompt: Option<String>,
    pub last_response: Option<String>,
}

fn resolve_hunk_tracker_mode(
    cli: Option<&str>,
    env: Option<&str>,
    config: Option<&str>,
) -> Option<String> {
    [cli, env, config]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

const LLM_CONFIG_TEMPLATE: &str = r#"[models]
default = "example/default"

[provider.example]
api_backend = "chat_completions"

[provider.example.options]
base_url = "https://api.example.com/v1"

# Authentication: choose one of the following options.
#
# Option 1: store the API key directly in this file.
# api_key = "sk-your-api-key"
#
# Option 2 (recommended): read the API key from an environment variable.
# env_key is the environment variable name, not the API key itself.
env_key = "EXAMPLE_API_KEY"
# Set its value before starting Grow:
# export EXAMPLE_API_KEY="sk-your-api-key"

[provider.example.models.default]
name = "Default"
context_window = 128000
"#;

fn validate_llm_config(raw: &toml::Value, cwd: Option<&Path>) -> Result<RuntimeConfig, String> {
    let cfg = RuntimeConfig::from_toml(raw.clone(), cwd)?;
    cfg.validate_llm_configuration()?;
    Ok(cfg)
}

fn load_validated_llm_config(
    fallback_raw: &toml::Value,
    cwd: Option<&Path>,
) -> Result<(toml::Value, RuntimeConfig), String> {
    match RuntimeConfig::load(cwd) {
        Ok(cfg) => {
            cfg.validate_llm_configuration()?;
            Ok((cfg.raw.clone(), cfg))
        }
        Err(_) => {
            let cfg = validate_llm_config(fallback_raw, cwd)?;
            Ok((fallback_raw.clone(), cfg))
        }
    }
}

fn ensure_llm_configured(
    mut raw: toml::Value,
    cwd: Option<&Path>,
) -> anyhow::Result<(toml::Value, RuntimeConfig)> {
    match load_validated_llm_config(&raw, cwd) {
        Ok(pair) => Ok(pair),
        Err(reason) => {
            let path = config::grow_home().join("config.toml");
            eprintln!("No LLM is configured: {reason}");
            eprintln!(
                "Configure one in {}:\n\n{LLM_CONFIG_TEMPLATE}",
                path.display()
            );
            if !io::stdin().is_terminal() {
                anyhow::bail!(
                    "No LLM is configured. Update {} with a [provider.<id>] model and [models].default before connecting.",
                    path.display()
                );
            }

            eprint!("Press Enter to open the configuration file, or Ctrl-C to cancel: ");
            io::stderr().flush()?;
            let mut answer = String::new();
            io::stdin().read_line(&mut answer)?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            if !path.exists() {
                config::fs_atomic::write_atomically(&path, LLM_CONFIG_TEMPLATE, Some(0o600))?;
            }
            let visual = std::env::var("VISUAL").ok();
            let editor = std::env::var("EDITOR").ok();
            let editor =
                external_editor::resolve_editor_command(visual.as_deref(), editor.as_deref());
            let status = std::process::Command::new(editor).arg(&path).status()?;
            if !status.success() {
                anyhow::bail!("editor `{editor}` exited unsuccessfully");
            }
            raw = config::load_effective_config_disk_only()
                .map_err(|error| anyhow::anyhow!("Failed to reload config: {error}"))?;
            load_validated_llm_config(&raw, cwd).map_err(|error| {
                anyhow::anyhow!(
                    "LLM configuration is still incomplete in {}: {error}",
                    path.display()
                )
            })
        }
    }
}

pub(crate) fn resolve_launch_permission_mode(
    flag: Option<&str>,
    raw_config: &toml::Value,
) -> PermissionMode {
    if let Some(raw) = flag
        && let Some(mode) = PermissionMode::from_canonical(raw)
    {
        return mode;
    }
    raw_config
        .get("ui")
        .and_then(|u| u.get("permission_mode"))
        .or_else(|| {
            raw_config
                .get("permissions")
                .and_then(|p| p.get("default_mode").or_else(|| p.get("mode")))
        })
        .and_then(toml::Value::as_str)
        .and_then(PermissionMode::from_canonical)
        .unwrap_or(PermissionMode::Ask)
}

pub async fn run(
    args: PagerArgs,
    bg_update_rx: Option<
        tokio::sync::oneshot::Receiver<Option<update::auto_update::UpdateAvailable>>,
    >,
) -> anyhow::Result<bool> {
    run_with_preloaded_config(args, bg_update_rx, None).await
}

pub async fn run_with_preloaded_config(
    args: PagerArgs,
    bg_update_rx: Option<
        tokio::sync::oneshot::Receiver<Option<update::auto_update::UpdateAvailable>>,
    >,
    preloaded_config: Option<(toml::Value, Option<RuntimeConfig>)>,
) -> anyhow::Result<bool> {
    let screen_mode_override = screen_mode_relaunch::take_screen_mode_env_override();
    let screen_mode_control_handoffs = screen_mode_relaunch::take_screen_mode_control_handoffs();
    let startup_start = std::time::Instant::now();
    let process_cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let launch_policy_setup_started = std::time::Instant::now();
    if args.trust {
        grow_runtime::trust::grant_folder_trust(&process_cwd);
    }
    let launch_policy_setup = launch_policy_setup_started.elapsed();

    let config_load_started = std::time::Instant::now();
    let (raw_config, mut runtime_config) = match preloaded_config {
        Some((raw, Some(cfg))) if cfg.validate_llm_configuration().is_ok() => (raw, cfg),
        Some((raw, _)) => ensure_llm_configured(raw, Some(process_cwd.as_path()))?,
        None => {
            let raw = config::load_effective_config_disk_only()
                .map_err(|e| anyhow::anyhow!("Failed to load config: {e}"))?;
            ensure_llm_configured(raw, Some(process_cwd.as_path()))?
        }
    };
    let config_load = config_load_started.elapsed();
    let pre_session_setup_started = std::time::Instant::now();

    tty_utils::redirect_native_stderr();
    tokio::task::spawn_blocking(|| {});
    crate::git_info::populate_from_cwd_async(process_cwd.clone());
    let pre_session_setup = pre_session_setup_started.elapsed();

    let select_started = std::time::Instant::now();
    let intent = args
        .session_startup_intent()
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let materialized = session_startup::materialize_startup(
        session_startup::MaterializeCtx::from_pager_args(&args),
        intent,
    )
    .await?;
    let session_selection = select_started.elapsed();

    let title_lookup_started = std::time::Instant::now();
    let mut session_title = match &materialized {
        session_startup::MaterializedStartup::Resume { title, .. }
        | session_startup::MaterializedStartup::Fork {
            parent_title: title,
            ..
        } => title.clone(),
        _ => None,
    };
    let title_lookup_id = match &materialized {
        session_startup::MaterializedStartup::Resume { session_id, .. } => {
            Some(session_id.as_str())
        }
        session_startup::MaterializedStartup::Fork {
            parent_session_id, ..
        } => Some(parent_session_id.as_str()),
        _ => None,
    };
    if session_title.is_none()
        && let Some(id) = title_lookup_id
        && let Ok(meta) = grow_runtime::storage::read_session_meta_in(&config::grow_home(), id)
    {
        session_title = meta
            .resolved_title()
            .and_then(crate::views::session_title::clean_single_line_session_title);
    }
    let session_title_lookup = title_lookup_started.elapsed();

    let session_cwd = match &materialized {
        session_startup::MaterializedStartup::Resume { original_cwd, .. }
        | session_startup::MaterializedStartup::Fork {
            parent_cwd: original_cwd,
            ..
        } => original_cwd.clone(),
        _ => None,
    };

    let connection_flags_setup_started = std::time::Instant::now();
    let env_hunk_tracker_mode = std::env::var("GROW_HUNK_TRACKER").ok();
    let config_hunk_tracker_mode = raw_config
        .get("ui")
        .and_then(|ui| ui.get("hunk_tracker_mode"))
        .and_then(|v| v.as_str());
    let hunk_tracker_mode = resolve_hunk_tracker_mode(
        args.hunk_tracker_mode.as_deref(),
        env_hunk_tracker_mode.as_deref(),
        config_hunk_tracker_mode,
    );
    let launch_permission_mode =
        resolve_launch_permission_mode(args.permission_mode_flag.as_deref(), &raw_config);
    runtime_config.permission_mode = launch_permission_mode;
    runtime_config
        .permission_rules
        .allow
        .extend(args.allow_rules.iter().cloned());
    runtime_config
        .permission_rules
        .deny
        .extend(args.deny_rules.iter().cloned());

    let connect_flags = crate::stream::ConnectFlags {
        runtime: None,
        sampling_attempt_lifecycle: false,
        subagents: !args.no_subagents,
        laziness_debug_log: None,
        client_identifier: args.client_identifier.clone(),
        hunk_tracker_mode,
        terminal: args.terminal,
        fs_read: args.fs_read,
        fs_write: args.fs_write,
        installer: args.installer.clone(),
        rules: args.rules.clone(),
        reasoning_effort_override: args
            .reasoning_effort
            .as_deref()
            .and_then(grow_runtime::config::parse_reasoning_effort),
        permission_rules: runtime_config.permission_rules.clone(),
        default_permission_mode: launch_permission_mode,
    };
    crate::stream::apply_config_writes(&connect_flags);
    let connection_flags_setup = connection_flags_setup_started.elapsed();

    let terminal_policy_setup_started = std::time::Instant::now();
    let mut config_watcher = crate::appearance::ConfigWatcher::from_toml(&raw_config);
    let alt_screen_config_mode = config_watcher.current().alt_screen;
    let term_ctx = crate::terminal::terminal_context();
    let is_control_mode = crate::terminal::detect_tmux_control_mode(term_ctx);
    let alt_screen_wants_fullscreen = crate::terminal::determine_alt_screen_policy(
        args.no_alt_screen,
        alt_screen_config_mode,
        term_ctx,
        is_control_mode,
    );
    let config_screen_mode = raw_config
        .get("ui")
        .and_then(|ui| ui.get("screen_mode"))
        .and_then(|v| v.as_str());
    let auto_minimal_mouse_leak = term_ctx.mouse_reporting_leaks_as_raw_text();
    let explicit_minimal = screen_mode_relaunch::effective_minimal_preference(
        args.minimal,
        args.fullscreen,
        config_screen_mode,
    );
    let screen_mode = screen_mode_relaunch::resolve_screen_mode(
        screen_mode_override,
        explicit_minimal.unwrap_or(auto_minimal_mouse_leak),
        alt_screen_wants_fullscreen,
    );
    MINIMAL_AUTO_SET_FOR_MOUSE_LEAK.store(
        screen_mode.is_minimal() && explicit_minimal.is_none() && screen_mode_override.is_none(),
        Ordering::Release,
    );
    let minimal = screen_mode.is_minimal();
    let relaunched_into_minimal = screen_mode_override == Some(ScreenMode::Minimal);
    let relaunched_into_fullscreen = screen_mode_override == Some(ScreenMode::Fullscreen);
    let terminal_policy_setup = terminal_policy_setup_started.elapsed();

    let terminal_resources_started = std::time::Instant::now();
    engage_startup_theme(screen_mode, &raw_config);
    let minimal_live_rows = config_watcher.current().minimal_live_rows;
    let (frame_tx, writer_sync, writer_event_rx, writer_thread) =
        crate::render::draw::spawn_writer_thread();
    let mut reader_thread = reader_thread::ReaderThread::absent();
    let cursor_blink = root::event_loop::load_initial_ui_config_from(&raw_config).cursor_blink;
    let terminal_resources = terminal_resources_started.elapsed();

    let terminal_started = std::time::Instant::now();
    let (mut terminal, screen_mode, terminal_query) = match init_terminal(
        screen_mode,
        minimal_live_rows,
        relaunched_into_minimal,
        frame_tx,
        writer_sync,
        cursor_blink,
    ) {
        Ok(initialized) => initialized,
        Err(error) => {
            let _ = writer_thread.join_within(std::time::Duration::from_secs(2));
            return Err(error.into());
        }
    };
    MINIMAL_SHOW_SWITCH_BACK_TO_FULLSCREEN.store(
        relaunched_into_minimal && screen_mode.is_minimal(),
        Ordering::Release,
    );
    apply_screen_mode_globals(screen_mode);
    finish_theme_after_probe(minimal, screen_mode, &raw_config);
    let _ = supports_sampling_attempt_lifecycle(screen_mode);
    if let Some(ref t) = session_title {
        set_terminal_title(t);
    }
    let terminal_setup = terminal_started.elapsed();

    let connection_started = std::time::Instant::now();
    let runtime = RuntimeController::new(process_cwd.clone(), None, runtime_config, None);
    let runtime_rx = runtime.subscribe();

    let effective_args = PagerArgs {
        resume_session: None,
        continue_last_session: false,
        session_id: None,
        fork_session: false,
        ..args
    };
    let term_state = root::event_loop::TerminalState {
        is_control_mode,
        screen_mode,
        relaunched_into_minimal,
        relaunched_into_fullscreen,
        initial_theme: crate::theme::cache::current_kind(),
        startup_start,
        config_load,
        pre_session_setup,
        launch_policy_setup,
        session_selection,
        session_title_lookup,
        connection_flags_setup,
        terminal_policy_setup,
        terminal_resources,
        terminal_setup,
        terminal_query,
        agent_connect: connection_started.elapsed(),
    };
    let result = root::event_loop::run(
        &mut terminal,
        runtime.clone(),
        runtime_rx,
        &raw_config,
        &mut config_watcher,
        &effective_args,
        session_cwd,
        term_state,
        materialized,
        screen_mode_control_handoffs,
        bg_update_rx,
        writer_event_rx,
        &mut reader_thread,
    )
    .await;
    runtime.shutdown().await;
    crate::unified_log::flush_blocking().await;
    let restore_result = restore_terminal(terminal, writer_thread, reader_thread, screen_mode);
    tty_utils::global_process_scope().kill_all();
    if let Err(cleanup_error) = restore_result {
        match &result {
            Ok(_) => {
                tracing::warn!(
                    error = %cleanup_error,
                    "terminal cleanup failed after successful event loop"
                )
            }
            Err(run_error) => {
                tracing::warn!(
                    error = %cleanup_error,
                    run_error = %run_error,
                    "terminal cleanup also failed"
                )
            }
        }
    }
    match result {
        Ok(run_result) => {
            if run_result.restart_for_update {
                return Ok(true);
            }
            if let Some(relaunch) = run_result.relaunch.as_ref() {
                if let Err(e) = screen_mode_relaunch::exec_screen_mode_relaunch(
                    &relaunch.session_id,
                    relaunch.minimal,
                    &relaunch.control_handoffs,
                ) {
                    tracing::error!(error = %e, "screen-mode relaunch failed");
                    print_relaunch_failure_hint(
                        &e,
                        &relaunch.session_id,
                        relaunch.minimal,
                        &mut io::stderr(),
                    );
                }
                return Ok(false);
            }
            if let Some(info) = run_result.exit_info {
                let width = crossterm::terminal::size().map_or(80, |(cols, _)| cols as usize);
                print_exit_resume_hint(&info, width, &mut io::stderr());
            }
            Ok(false)
        }
        Err(run_error) => Err(run_error),
    }
}

fn print_exit_resume_hint(info: &ExitInfo, max_width: usize, w: &mut impl Write) {
    use crate::render::line_utils::truncate_str;
    let _ = writeln!(w);
    if let Some(summary) = &info.summary {
        let _ = writeln!(w, "{}", truncate_str(&summary.title, max_width));
        if let Some(prompt) = summary.last_prompt.as_deref() {
            let _ = writeln!(w, "> {}", truncate_str(prompt, max_width.saturating_sub(2)));
        }
        if let Some(response) = summary.last_response.as_deref() {
            let _ = writeln!(
                w,
                "  {}",
                truncate_str(response, max_width.saturating_sub(2))
            );
        }
        let _ = writeln!(w);
    }
    let _ = writeln!(w, "Resume this session with:");
    if info.minimal {
        let _ = writeln!(w, "  grow --minimal --resume {}", info.session_id);
    } else {
        let _ = writeln!(w, "  grow --resume {}", info.session_id);
    }
}

fn print_relaunch_failure_hint(
    error: &impl std::fmt::Display,
    session_id: &str,
    want_minimal: bool,
    w: &mut impl Write,
) {
    let _ = writeln!(w, "Failed to relaunch in requested mode: {error}");
    let _ = writeln!(w, "Resume this session with:");
    let _ = writeln!(
        w,
        "  {}",
        screen_mode_relaunch::screen_mode_relaunch_resume_hint(session_id, want_minimal),
    );
}

fn disable_mouse_paste_raw() {
    with_locked_stderr(|stderr| {
        let _ = stderr.write_all(crash_handler::terminal::MOUSE_PASTE_RESET);
        let _ = stderr.flush();
    });
}

fn drain_pending_events() {
    drain_pending_events_with_timeout(std::time::Duration::from_millis(0));
}

fn drain_pending_events_with_timeout(timeout: std::time::Duration) {
    while crossterm::event::poll(timeout).unwrap_or(false) {
        if crossterm::event::read().is_err() {
            break;
        }
    }
}

fn drain_exit_events_for(grace: std::time::Duration) {
    let deadline = std::time::Instant::now() + grace;
    while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) {
        if !crossterm::event::poll(remaining).unwrap_or(false) || crossterm::event::read().is_err()
        {
            break;
        }
    }
}

#[cfg(windows)]
fn configure_windows_console() {
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4u32;
    const ENABLE_PROCESSED_OUTPUT: u32 = 0x0001;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    const CP_UTF8: u32 = 65001;
    unsafe extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> *mut core::ffi::c_void;
        fn GetConsoleMode(hConsoleHandle: *mut core::ffi::c_void, lpMode: *mut u32) -> i32;
        fn SetConsoleMode(hConsoleHandle: *mut core::ffi::c_void, dwMode: u32) -> i32;
        fn SetConsoleOutputCP(wCodePageID: u32) -> i32;
    }
    unsafe {
        SetConsoleOutputCP(CP_UTF8);
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        if handle.is_null() || handle == -1_isize as *mut _ {
            return;
        }
        let mut mode: u32 = 0;
        if GetConsoleMode(handle, &mut mode) == 0 {
            return;
        }
        let _ = SetConsoleMode(
            handle,
            mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        );
    }
}

#[cfg(any(windows, test))]
pub(crate) mod win_native_selection {
    const ENABLE_WINDOW_INPUT: u32 = 0x0008;
    const ENABLE_MOUSE_INPUT: u32 = 0x0010;
    const ENABLE_QUICK_EDIT_MODE: u32 = 0x0040;
    const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;

    pub(crate) fn native_selection_mode(mode: u32) -> u32 {
        (mode & !ENABLE_MOUSE_INPUT)
            | ENABLE_EXTENDED_FLAGS
            | ENABLE_QUICK_EDIT_MODE
            | ENABLE_WINDOW_INPUT
    }

    #[cfg(windows)]
    pub(crate) use imp::{enable_native_selection, restore_stdin_mode};

    #[cfg(windows)]
    mod imp {
        use std::sync::atomic::{AtomicU64, Ordering};
        const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6u32;
        static ORIGINAL_STDIN_MODE: AtomicU64 = AtomicU64::new(u64::MAX);
        unsafe extern "system" {
            fn GetStdHandle(nStdHandle: u32) -> *mut core::ffi::c_void;
            fn GetConsoleMode(hConsoleHandle: *mut core::ffi::c_void, lpMode: *mut u32) -> i32;
            fn SetConsoleMode(hConsoleHandle: *mut core::ffi::c_void, dwMode: u32) -> i32;
        }

        fn stdin_console_mode() -> Option<(*mut core::ffi::c_void, u32)> {
            unsafe {
                let handle = GetStdHandle(STD_INPUT_HANDLE);
                if handle.is_null() || handle == -1_isize as *mut _ {
                    return None;
                }
                let mut mode: u32 = 0;
                if GetConsoleMode(handle, &mut mode) == 0 {
                    return None;
                }
                Some((handle, mode))
            }
        }

        pub(crate) fn enable_native_selection() {
            let Some((handle, mode)) = stdin_console_mode() else {
                return;
            };
            let _ = ORIGINAL_STDIN_MODE.compare_exchange(
                u64::MAX,
                u64::from(mode),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            let new_mode = super::native_selection_mode(mode);
            if new_mode != mode {
                unsafe {
                    let _ = SetConsoleMode(handle, new_mode);
                }
            }
        }

        pub(crate) fn restore_stdin_mode() {
            let saved = ORIGINAL_STDIN_MODE.swap(u64::MAX, Ordering::AcqRel);
            let Ok(saved) = u32::try_from(saved) else {
                return;
            };
            if let Some((handle, current)) = stdin_console_mode()
                && current != saved
            {
                unsafe {
                    let _ = SetConsoleMode(handle, saved);
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        const ENABLE_PROCESSED_INPUT: u32 = 0x0001;
        const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;

        #[test]
        fn asserts_quick_edit_and_resize_clears_mouse_input() {
            let mode = native_selection_mode(ENABLE_MOUSE_INPUT);
            assert_eq!(mode & ENABLE_MOUSE_INPUT, 0, "app mouse reporting off");
            assert_ne!(mode & ENABLE_QUICK_EDIT_MODE, 0, "QuickEdit on");
            assert_ne!(mode & ENABLE_EXTENDED_FLAGS, 0, "extended-flags gate on");
            assert_ne!(mode & ENABLE_WINDOW_INPUT, 0, "resize events on");
        }

        #[test]
        fn preserves_unrelated_bits() {
            let input = ENABLE_PROCESSED_INPUT | ENABLE_VIRTUAL_TERMINAL_INPUT;
            let mode = native_selection_mode(input);
            assert_eq!(mode & input, input);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorStylePolicy {
    Inherit,
    ForceBlinking,
    ForceSteady,
}

fn cursor_style_policy(cursor_blink: Option<bool>) -> CursorStylePolicy {
    match cursor_blink {
        None => CursorStylePolicy::Inherit,
        Some(true) => CursorStylePolicy::ForceBlinking,
        Some(false) => CursorStylePolicy::ForceSteady,
    }
}

fn init_terminal(
    mode: ScreenMode,
    minimal_live_rows: u16,
    clear_main_screen: bool,
    frame_tx: crate::render::draw::WriterSender,
    writer_sync: crate::render::draw::WriterSync,
    cursor_blink: Option<bool>,
) -> io::Result<(PagerTerminal, ScreenMode, std::time::Duration)> {
    crash_handler::enable_terminal_escape_restore();
    terminal::enable_raw_mode()?;
    #[cfg(windows)]
    configure_windows_console();
    let want_minimal = mode.is_minimal();
    let initialized = (move || -> io::Result<(PagerTerminal, ScreenMode, std::time::Duration)> {
        drain_pending_events();
        set_terminal_title("");
        if want_minimal && clear_main_screen {
            with_locked_stderr(|stderr| {
                execute!(
                    stderr,
                    Clear(ClearType::All),
                    Clear(ClearType::Purge),
                    cursor::MoveTo(0, 0),
                )
            })?;
        }
        if mode.is_fullscreen() {
            with_locked_stderr(|stderr| execute!(stderr, EnterAlternateScreen))?;
        }
        #[cfg(windows)]
        if want_minimal {
            win_native_selection::enable_native_selection();
        }
        with_locked_stderr(|stderr| {
            if !want_minimal {
                execute!(stderr, event::EnableMouseCapture)?;
            } else if crate::terminal::terminal_context().mouse_reporting_leaks_as_raw_text() {
                let _ = stderr.write_all(crash_handler::terminal::MOUSE_TRACKING_RESET);
            }
            execute!(
                stderr,
                event::EnableFocusChange,
                event::EnableBracketedPaste,
                cursor::Hide,
            )?;
            let policy = cursor_style_policy(cursor_blink);
            match policy {
                CursorStylePolicy::Inherit => {}
                CursorStylePolicy::ForceBlinking => {
                    execute!(
                        stderr,
                        cursor::EnableBlinking,
                        SetCursorStyle::BlinkingBlock
                    )?;
                }
                CursorStylePolicy::ForceSteady => {
                    execute!(stderr, cursor::DisableBlinking, SetCursorStyle::SteadyBlock)?;
                }
            }
            CURSOR_STYLE_FORCED.store(policy != CursorStylePolicy::Inherit, Ordering::Release);
            io::Result::Ok(())
        })?;
        MOUSE_CAPTURE_ENABLED.store(!want_minimal, Ordering::Release);
        set_panic_hook(mode);
        signal_handler::install(mode);
        let terminal_query_started = std::time::Instant::now();
        let drain_timeout = if crate::terminal::terminal_context().vte_version.is_some() {
            std::time::Duration::from_millis(20)
        } else {
            std::time::Duration::ZERO
        };
        drain_pending_events_with_timeout(drain_timeout);
        crate::theme::apply_cursor_color();
        let ctx = crate::terminal::terminal_context();
        let skip_reason: Option<&str> = ctx.kitty_skip_reason().or_else(|| {
            if crate::terminal::probe_keyboard_enhancement_support() {
                None
            } else {
                Some("unsupported")
            }
        });
        crate::terminal::da2::probe_at_startup();
        let flags = crate::terminal::negotiated_kitty_flags(
            skip_reason,
            crate::terminal::da2::detected_packed(),
        );
        let pushed_flags = if flags.is_empty() {
            tracing::info!(
                kitty.flags = "none",
                kitty.skipped_reason = skip_reason.unwrap_or("unknown"),
                "kitty keyboard protocol skipped"
            );
            flags
        } else if with_locked_stderr(|stderr| {
            execute!(stderr, event::PushKeyboardEnhancementFlags(flags)).is_ok()
        }) {
            tracing::info!(
                kitty.flags = ?flags,
                kitty.disambiguate = true,
                kitty.report_event_types =
                    flags.contains(event::KeyboardEnhancementFlags::REPORT_EVENT_TYPES),
                kitty.report_all_keys = false,
                "kitty keyboard protocol pushed"
            );
            flags
        } else {
            tracing::warn!("kitty keyboard protocol push failed");
            event::KeyboardEnhancementFlags::empty()
        };
        crate::terminal::set_pushed_kitty_flags(pushed_flags);
        if mode.is_fullscreen() {
            let backend = CrosstermBackend::new(
                crate::render::draw::TermWriter::new(frame_tx, writer_sync)
                    .map_err(io::Error::other)?,
            );
            Ok((
                ratatui_inline::Terminal::new(backend)?,
                ScreenMode::Fullscreen,
                terminal_query_started.elapsed(),
            ))
        } else {
            let (cols, rows) = crossterm::terminal::size()?;
            let viewport_rows = if want_minimal {
                minimal_live_rows.clamp(3, rows.saturating_sub(1).max(3))
            } else {
                rows
            };
            let probe_backend = CrosstermBackend::new(
                crate::render::draw::TermWriter::new(frame_tx.clone(), writer_sync.clone())
                    .map_err(io::Error::other)?,
            );
            if let Ok(term) = ratatui_inline::Terminal::with_options(
                probe_backend,
                ratatui::TerminalOptions {
                    viewport: ratatui::Viewport::Inline(viewport_rows),
                },
            ) {
                return Ok((
                    term,
                    if want_minimal {
                        ScreenMode::Minimal
                    } else {
                        ScreenMode::Inline
                    },
                    terminal_query_started.elapsed(),
                ));
            }
            if want_minimal {
                tracing::warn!(
                    "minimal: inline viewport probe failed; downgrading to full-height inline"
                );
                with_locked_stderr(|stderr| execute!(stderr, event::EnableMouseCapture))?;
                MOUSE_CAPTURE_ENABLED.store(true, Ordering::Release);
                let retry_backend = CrosstermBackend::new(
                    crate::render::draw::TermWriter::new(frame_tx.clone(), writer_sync.clone())
                        .map_err(io::Error::other)?,
                );
                if let Ok(term) = ratatui_inline::Terminal::with_options(
                    retry_backend,
                    ratatui::TerminalOptions {
                        viewport: ratatui::Viewport::Inline(rows),
                    },
                ) {
                    return Ok((term, ScreenMode::Inline, terminal_query_started.elapsed()));
                }
            } else {
                tracing::error!("inline viewport probe failed, using Viewport::Fixed");
            }
            with_locked_stderr(|stderr| {
                execute!(
                    stderr,
                    crossterm::terminal::ScrollUp(rows),
                    cursor::MoveTo(0, 0),
                )
            })?;
            let backend = CrosstermBackend::new(
                crate::render::draw::TermWriter::new(frame_tx, writer_sync)
                    .map_err(io::Error::other)?,
            );
            let term = ratatui_inline::Terminal::with_options(
                backend,
                ratatui::TerminalOptions {
                    viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(
                        0, 0, cols, rows,
                    )),
                },
            )?;
            Ok((term, ScreenMode::Inline, terminal_query_started.elapsed()))
        }
    })()
    .inspect_err(|_| {
        let _ = bounded_teardown(
            move || emit_terminal_teardown_sequences(mode, None),
            std::time::Duration::from_millis(250),
        );
        let _ = terminal::disable_raw_mode();
        signal_handler::mark_restored();
        crash_handler::disable_terminal_escape_restore();
    })?;
    Ok(initialized)
}

fn drain_writer_thread_before_teardown(
    terminal: PagerTerminal,
    writer_thread: crate::render::draw::WriterThread,
) -> io::Result<crate::render::draw::WriterJoin> {
    drop(terminal);
    writer_thread.join_within(std::time::Duration::from_secs(2))
}

fn emit_terminal_teardown_sequences(mode: ScreenMode, inline_cursor_row: Option<u16>) -> bool {
    with_locked_stderr(|stderr| {
        let _ = stderr.write_all(crate::notifications::progress::OSC_CLEAR.as_bytes());
        let _ = stderr.flush();
    });
    with_locked_stderr(|stderr| {
        let _ = execute!(stderr, crossterm::terminal::EndSynchronizedUpdate);
    });
    crate::theme::reset_cursor_color();
    if MOUSE_CAPTURE_ENABLED.swap(false, Ordering::AcqRel) {
        disable_mouse_paste_raw();
        #[cfg(windows)]
        with_locked_stderr(|stderr| {
            let _ = execute!(stderr, event::DisableMouseCapture);
        });
    }
    with_locked_stderr(|stderr| {
        let _ = execute!(stderr, event::DisableFocusChange);
    });
    let pop_written = crate::terminal::take_kitty_flags_pushed()
        && with_locked_stderr(|stderr| {
            execute!(stderr, event::PopKeyboardEnhancementFlags).is_ok()
        });
    let restore_style = CURSOR_STYLE_FORCED.load(Ordering::Acquire);
    if mode.is_fullscreen() {
        with_locked_stderr(|stderr| {
            if restore_style {
                let _ = execute!(stderr, SetCursorStyle::DefaultUserShape);
            }
            let _ = execute!(stderr, cursor::Show, LeaveAlternateScreen);
        });
    } else {
        if mode.is_minimal() {
            with_locked_stderr(|stderr| {
                let _ = crate::minimal_history::leave_history_alt_screen_for_teardown(stderr);
            });
        }
        let rows = crossterm::terminal::size().map(|(_, r)| r).unwrap_or(24);
        let last = rows.saturating_sub(1);
        let target = inline_cursor_row.unwrap_or(last).min(last);
        with_locked_stderr(|stderr| {
            if restore_style {
                let _ = execute!(stderr, SetCursorStyle::DefaultUserShape);
            }
            let _ = execute!(stderr, cursor::MoveTo(0, target), cursor::Show);
            let _ = writeln!(stderr);
            let _ = stderr.flush();
        });
    }
    #[cfg(windows)]
    win_native_selection::restore_stdin_mode();
    pop_written
}

fn restore_terminal_with(
    mut terminal: PagerTerminal,
    writer_thread: crate::render::draw::WriterThread,
    reader_thread: reader_thread::ReaderThread,
    mode: ScreenMode,
    drain: impl FnOnce(
        PagerTerminal,
        crate::render::draw::WriterThread,
    ) -> io::Result<crate::render::draw::WriterJoin>,
    teardown: impl FnOnce(ScreenMode, Option<u16>) -> bool + Send + 'static,
    fence: impl FnOnce(reader_thread::ReaderJoin, bool, bool),
) -> io::Result<()> {
    let _timer = diagnostics::instrumentation::timer("pager.exit.restore_terminal");
    let reader_join = reader_thread.join_within(reader_thread::READER_JOIN_GRACE);
    if mode.is_fullscreen() && !writer_thread.writer_sync().failed() {
        let _ = terminal.clear();
        {
            use std::io::Write;
            let _ = terminal.backend_mut().flush();
        }
    }
    let inline_cursor_row = (!mode.is_fullscreen()).then(|| terminal.viewport_area().bottom());
    let drain_result = drain(terminal, writer_thread);
    let writer_joined = matches!(&drain_result, Ok(crate::render::draw::WriterJoin::Joined));
    let teardown_result = bounded_teardown(
        move || teardown(mode, inline_cursor_row),
        std::time::Duration::from_secs(2),
    );
    if teardown_result.is_none() {
        tracing::warn!("terminal teardown exceeded its bounded grace");
    }
    let pop_written = teardown_result.unwrap_or(false);
    fence(reader_join, writer_joined, pop_written);
    let _ = terminal::disable_raw_mode();
    signal_handler::mark_restored();
    crash_handler::disable_terminal_escape_restore();
    tty_utils::restore_native_stderr();
    drain_result.map(|_| ())
}

fn restore_terminal(
    terminal: PagerTerminal,
    writer_thread: crate::render::draw::WriterThread,
    reader_thread: reader_thread::ReaderThread,
    mode: ScreenMode,
) -> io::Result<()> {
    let flags_pushed = crate::terminal::kitty_flags_pushed();
    restore_terminal_with(
        terminal,
        writer_thread,
        reader_thread,
        mode,
        drain_writer_thread_before_teardown,
        emit_terminal_teardown_sequences,
        move |reader, writer_joined, pop_written| {
            run_pop_fence(flags_pushed, reader, writer_joined, pop_written)
        },
    )
}

fn bounded_teardown(
    f: impl FnOnce() -> bool + Send + 'static,
    grace: std::time::Duration,
) -> Option<bool> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let handle = std::thread::Builder::new()
        .name("terminal-teardown".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .ok()?;
    let result = rx.recv_timeout(grace).ok();
    drop(handle);
    result
}

fn run_pop_fence(
    flags_pushed: bool,
    reader: reader_thread::ReaderJoin,
    writer_joined: bool,
    pop_written: bool,
) {
    let reason = fence_skip_reason(flags_pushed, reader, writer_joined, pop_written);
    if let Some(reason) = reason {
        tracing::info!(reason, ?reader, "kitty pop fence skipped");
        if reader != reader_thread::ReaderJoin::TimedOut && writer_joined {
            drain_exit_events_for(std::time::Duration::from_millis(10));
        }
    } else {
        let report = crate::terminal::pop_fence::run(std::time::Duration::from_secs(1));
        tracing::info!(
            ?reader,
            outcome = ?report.outcome,
            residue_bytes = report.residue_bytes,
            elapsed = ?report.elapsed,
            "kitty pop fence"
        );
        if matches!(
            report.outcome,
            crate::terminal::pop_fence::PopFenceOutcome::QueryFailed
                | crate::terminal::pop_fence::PopFenceOutcome::Unsupported
        ) {
            drain_exit_events_for(std::time::Duration::from_millis(10));
        }
    }
}

fn fence_skip_reason(
    flags_pushed: bool,
    reader: reader_thread::ReaderJoin,
    writer_joined: bool,
    pop_written: bool,
) -> Option<&'static str> {
    if !writer_joined {
        Some("writer_unavailable")
    } else if reader == reader_thread::ReaderJoin::TimedOut {
        Some("reader_alive")
    } else if !flags_pushed {
        Some("no_flags")
    } else if !pop_written {
        Some("pop_write_failed")
    } else {
        None
    }
}

pub(crate) fn set_terminal_title(title: &str) {
    let full = terminal_title_string(title);
    with_locked_stderr(|stderr| {
        let _ = execute!(stderr, SetTitle(full));
    });
}

fn terminal_title_string(title: &str) -> String {
    let sanitized: String = title.chars().filter(|c| !c.is_control()).collect();
    if sanitized.is_empty() {
        "grow".into()
    } else {
        let truncated: String = sanitized.chars().take(80 - 6).collect();
        format!("{} - grow", truncated)
    }
}

fn set_panic_hook(mode: ScreenMode) {
    let hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = bounded_teardown(
            move || emit_terminal_teardown_sequences(mode, None),
            std::time::Duration::from_millis(250),
        );
        let _ = terminal::disable_raw_mode();
        signal_handler::mark_restored();
        crash_handler::disable_terminal_escape_restore();
        tty_utils::restore_native_stderr();
        tty_utils::global_process_scope().kill_all();
        hook(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn try_parse_pager(args: &[&str]) -> Result<PagerArgs, clap::Error> {
        PagerArgs::try_parse_from(args)
    }

    #[test]
    fn sampling_attempt_lifecycle_matches_effective_screen_mode() {
        assert!(supports_sampling_attempt_lifecycle(ScreenMode::Fullscreen));
        assert!(supports_sampling_attempt_lifecycle(ScreenMode::Inline));
        assert!(!supports_sampling_attempt_lifecycle(ScreenMode::Minimal));
    }

    #[test]
    fn cursor_blink_config_maps_to_policy() {
        assert_eq!(cursor_style_policy(None), CursorStylePolicy::Inherit);
        assert_eq!(
            cursor_style_policy(Some(true)),
            CursorStylePolicy::ForceBlinking
        );
        assert_eq!(
            cursor_style_policy(Some(false)),
            CursorStylePolicy::ForceSteady
        );
    }

    #[test]
    fn llm_config_template_explains_both_credential_options() {
        let raw: toml::Value = toml::from_str(LLM_CONFIG_TEMPLATE).unwrap();
        assert!(validate_llm_config(&raw, None).is_ok());

        let options = &raw["provider"]["example"]["options"];
        assert_eq!(options["env_key"].as_str(), Some("EXAMPLE_API_KEY"));
        assert!(options.get("api_key").is_none());
    }

    #[test]
    fn terminal_title_strips_control_characters() {
        assert_eq!(
            terminal_title_string("evil\x07\x1b]52;c;payload\x07title"),
            "evil]52;c;payloadtitle - grow"
        );
        assert_eq!(terminal_title_string("\x07\x1b\x00"), "grow");
        assert_eq!(terminal_title_string(""), "grow");
        assert_eq!(terminal_title_string("My chat"), "My chat - grow");
    }

    #[test]
    fn hunk_tracker_mode_nothing_set_is_none() {
        assert_eq!(resolve_hunk_tracker_mode(None, None, None), None);
    }

    #[test]
    fn cli_resume_parses_session_id() {
        let args = try_parse_pager(&["grow-pager", "--resume", "abc-123"]).unwrap();
        assert_eq!(args.session_to_resume(), Some("abc-123"));
    }

    #[test]
    fn print_exit_resume_hint_writes_expected_lines() {
        let info = ExitInfo {
            session_id: "sess-abc".to_string(),
            minimal: false,
            summary: None,
        };
        let mut buf = Vec::new();
        print_exit_resume_hint(&info, 80, &mut buf);
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "\nResume this session with:\n  grow --resume sess-abc\n"
        );
    }

    #[test]
    fn mouse_capture_enabled_is_thread_local_in_tests() {
        clear_mouse_capture_enabled_for_test();
        assert_eq!(MOUSE_CAPTURE_ENABLED_TEST.with(std::cell::Cell::get), None);

        set_mouse_capture_enabled(true);
        assert_eq!(
            MOUSE_CAPTURE_ENABLED_TEST.with(std::cell::Cell::get),
            Some(true)
        );
        assert!(mouse_capture_enabled());

        // Spawned worker thread starts with an independent TLS slot (None),
        // writes its own value without clobbering this thread, and clears cleanly.
        let worker_seen = std::thread::spawn(|| {
            let initial_tls = MOUSE_CAPTURE_ENABLED_TEST.with(std::cell::Cell::get);
            set_mouse_capture_enabled(false);
            let after_false = mouse_capture_enabled();
            set_mouse_capture_enabled(true);
            let after_true = mouse_capture_enabled();
            clear_mouse_capture_enabled_for_test();
            let after_clear = MOUSE_CAPTURE_ENABLED_TEST.with(std::cell::Cell::get);
            (initial_tls, after_false, after_true, after_clear)
        })
        .join()
        .unwrap();
        assert_eq!(
            worker_seen,
            (None, false, true, None),
            "sibling test thread must have an independent thread-local slot"
        );
        assert!(
            mouse_capture_enabled(),
            "sibling thread writes/clears must not clobber this thread's override"
        );

        set_mouse_capture_enabled(false);
        assert!(!mouse_capture_enabled());

        clear_mouse_capture_enabled_for_test();
        assert_eq!(MOUSE_CAPTURE_ENABLED_TEST.with(std::cell::Cell::get), None);
    }
}
