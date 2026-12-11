//! Grow v3 CLI composition root (`grow`).
//!
//! Wires the terminal UI (`pager` + `pager-minimal`), single-turn headless mode
//! (`grow -p`), and local subcommands (`models`, `sessions`, `mcp`,
//! `worktree`, `export`, `replay`, `trace`, `trajectory`, `doctor`, `du`,
//! `wrap`, `update`, `version`, `completions`, `dashboard`) directly in-process
//! over `grow-runtime` and `solaris-agent` — with zero ACP server or leader daemon.

#[cfg(all(feature = "jemalloc", unix))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(all(feature = "jemalloc", feature = "release-dist", unix))]
mod jemalloc_malloc_conf {
    #[repr(transparent)]
    struct MallocConfPtr(*const u8);
    unsafe impl Sync for MallocConfPtr {}
    static CONF: [u8; 63] = *b"prof:true,prof_active:false,lg_prof_sample:19,prof_final:false\0";
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    #[used]
    #[unsafe(export_name = "malloc_conf")]
    static MALLOC_CONF: MallocConfPtr = MallocConfPtr(CONF.as_ptr());
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[used]
    #[unsafe(export_name = "_rjem_malloc_conf")]
    static MALLOC_CONF: MallocConfPtr = MallocConfPtr(CONF.as_ptr());
}

use std::num::NonZeroUsize;

use anyhow::{Context, Result};
use grow_runtime::PermissionMode;
use grow_runtime::ui_settings::persist_user_toml_setting;
use pager::app::{Command, PagerArgs};
use update::{UpdateConfig, auto_update, enforce_version_policy_or_exit};

const HEADLESS_ENTRYPOINT: &str = "headless";
const RUNTIME_SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);
const GROW_WORKER_THREADS_ENV: &str = "GROW_WORKER_THREADS";
const DEFAULT_MAX_WORKER_THREADS: NonZeroUsize = NonZeroUsize::new(8).unwrap();

fn init_tracing_simple(app_entrypoint: &'static str) {
    use diagnostics::debug_log::RMCP_SSE_NOISE_TARGET;
    use tracing_subscriber::{EnvFilter, Layer as _, fmt, layer::SubscriberExt as _};
    let default_filter = if app_entrypoint == HEADLESS_ENTRYPOINT {
        "off"
    } else {
        "error"
    };
    let env_filter = match EnvFilter::try_from_default_env() {
        Ok(filter) => filter.add_directive(
            format!("{RMCP_SSE_NOISE_TARGET}=error")
                .parse()
                .expect("static rmcp directive must parse"),
        ),
        Err(_) => EnvFilter::new(default_filter),
    };
    let fmt_layer = fmt::layer()
        .with_target(false)
        .with_ansi(true)
        .with_writer(std::io::stderr);
    let registry = tracing_subscriber::registry()
        .with(fmt_layer.with_filter(env_filter))
        .with(diagnostics::sampling_log::layer())
        .with(diagnostics::instrumentation::layer())
        .with(diagnostics::hooks_log::layer());
    diagnostics::debug_log::install_firehose(registry, app_entrypoint);
}

fn env_flag_enabled(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn shutdown_and_flush_diagnostics(exit_code: i32) -> ! {
    diagnostics::debug_log::flush();
    std::process::exit(exit_code);
}

#[cfg(unix)]
fn raise_fd_limit() {
    #[cfg(target_os = "macos")]
    const TARGET: libc::rlim_t = 8192;
    #[cfg(not(target_os = "macos"))]
    const TARGET: libc::rlim_t = 65536;
    unsafe {
        let mut rlim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rlim) != 0 {
            return;
        }
        let new_cur = rlim.rlim_max.min(TARGET);
        if new_cur <= rlim.rlim_cur {
            return;
        }
        let old = rlim.rlim_cur;
        rlim.rlim_cur = new_cur;
        if libc::setrlimit(libc::RLIMIT_NOFILE, &rlim) == 0 {
            tracing::trace!(old, new = new_cur, "raised RLIMIT_NOFILE");
        }
    }
}

#[cfg(not(unix))]
fn raise_fd_limit() {}

fn flag_dashboard_at_startup_if_requested(args: &mut PagerArgs) -> Result<()> {
    if !matches!(args.command, Some(Command::Dashboard)) {
        return Ok(());
    }
    if !pager::views::dashboard::dashboard_enabled() {
        anyhow::bail!(
            "the Agent Dashboard is disabled. Enable it by removing \
             `[dashboard] enabled = false` from ~/.grow/config.toml and \
             unsetting GROW_AGENT_DASHBOARD=0."
        );
    }
    args.command = None;
    unsafe { std::env::set_var("GROW_OPEN_DASHBOARD_AT_STARTUP", "1") };
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum WorkerCount {
    Accepted(NonZeroUsize),
    Clamped {
        requested: i128,
        used: NonZeroUsize,
        cores: NonZeroUsize,
    },
    Ignored {
        value: String,
        used: NonZeroUsize,
    },
}

impl WorkerCount {
    fn used(&self) -> NonZeroUsize {
        match self {
            Self::Accepted(used) | Self::Clamped { used, .. } | Self::Ignored { used, .. } => *used,
        }
    }

    fn notice(&self) -> Option<String> {
        match self {
            Self::Accepted(_) => None,
            Self::Clamped {
                requested,
                used,
                cores,
            } => Some(format!(
                "grow: clamped {GROW_WORKER_THREADS_ENV}={requested} to {used} (valid range is 1..={cores})"
            )),
            Self::Ignored { value, .. } => Some(format!(
                "grow: ignoring {GROW_WORKER_THREADS_ENV}={value:?} (not a valid integer)"
            )),
        }
    }
}

fn cli_worker_threads() -> NonZeroUsize {
    let cores = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
    let resolved = match std::env::var(GROW_WORKER_THREADS_ENV) {
        Ok(value) => worker_threads_from(Some(&value), cores),
        Err(std::env::VarError::NotPresent) => worker_threads_from(None, cores),
        Err(std::env::VarError::NotUnicode(value)) => WorkerCount::Ignored {
            value: value.to_string_lossy().into_owned(),
            used: default_worker_threads(cores),
        },
    };
    if let Some(notice) = resolved.notice() {
        eprintln!("{notice}");
    }
    resolved.used()
}

fn worker_threads_from(env_override: Option<&str>, cores: NonZeroUsize) -> WorkerCount {
    match env_override {
        Some(value) => resolve_worker_override(value, cores),
        None => WorkerCount::Accepted(default_worker_threads(cores)),
    }
}

fn default_worker_threads(cores: NonZeroUsize) -> NonZeroUsize {
    cores.min(DEFAULT_MAX_WORKER_THREADS)
}

fn resolve_worker_override(value: &str, cores: NonZeroUsize) -> WorkerCount {
    let Ok(requested) = value.trim().parse::<i128>() else {
        return WorkerCount::Ignored {
            value: value.to_owned(),
            used: default_worker_threads(cores),
        };
    };
    let clamped = requested.clamp(1, cores.get() as i128) as usize;
    let used = NonZeroUsize::new(clamped).expect("clamp floor of 1 guarantees non-zero");
    if requested == used.get() as i128 {
        WorkerCount::Accepted(used)
    } else {
        WorkerCount::Clamped {
            requested,
            used,
            cores,
        }
    }
}

fn run_and_shutdown<F: std::future::Future>(
    runtime: tokio::runtime::Runtime,
    fut: F,
    grace: std::time::Duration,
) -> F::Output {
    let output = runtime.block_on(fut);
    let _timer = diagnostics::instrumentation::timer("cli.exit.runtime_shutdown");
    runtime.shutdown_timeout(grace);
    output
}

#[cfg(all(feature = "jemalloc", unix))]
fn purge_jemalloc_retained_pages() {
    static NAME: &[u8] = b"arena.4096.purge\0";
    let ret = unsafe {
        tikv_jemalloc_sys::mallctl(
            NAME.as_ptr().cast(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 {
        static WARN_ONCE: std::sync::Once = std::sync::Once::new();
        WARN_ONCE.call_once(|| {
            tracing::warn!(
                errno = ret,
                "jemalloc arena purge mallctl failed; retained-page release is inert"
            );
        });
    }
}

#[cfg(all(feature = "jemalloc", unix))]
fn jemalloc_allocator_stats() -> Option<pager::memory_trace::AllocatorStats> {
    unsafe fn gauge(name: &[u8]) -> Option<u64> {
        unsafe {
            tikv_jemalloc_ctl::raw::read::<usize>(name)
                .ok()
                .map(|v| v as u64)
        }
    }
    unsafe {
        tikv_jemalloc_ctl::raw::write(b"epoch\0", 1u64).ok()?;
        Some(pager::memory_trace::AllocatorStats {
            allocated: gauge(b"stats.allocated\0")?,
            active: gauge(b"stats.active\0")?,
            resident: gauge(b"stats.resident\0")?,
            mapped: gauge(b"stats.mapped\0")?,
            retained: gauge(b"stats.retained\0")?,
            metadata: gauge(b"stats.metadata\0")?,
        })
    }
}

#[cfg(all(feature = "jemalloc", unix))]
fn jemalloc_stats_dump() -> String {
    unsafe extern "C" fn append(opaque: *mut std::ffi::c_void, msg: *const std::ffi::c_char) {
        unsafe {
            let out = &mut *opaque.cast::<String>();
            out.push_str(&std::ffi::CStr::from_ptr(msg).to_string_lossy());
        }
    }
    let mut out = String::new();
    unsafe {
        tikv_jemalloc_sys::malloc_stats_print(
            Some(append),
            (&raw mut out).cast(),
            std::ptr::null(),
        );
    }
    out
}

fn version_text(channel_label: &str) -> String {
    format!(
        "grow {}\n",
        version::display_version_with_commit(env!("VERSION_WITH_COMMIT"), channel_label)
    )
}

fn write_version(writer: &mut impl std::io::Write, channel_label: &str) -> std::io::Result<()> {
    writer.write_all(version_text(channel_label).as_bytes())
}

fn dispatch_version_if_requested(args: &PagerArgs) -> bool {
    if !args.version {
        return false;
    }
    if let Err(error) = write_version(&mut std::io::stdout().lock(), update::channel_label()) {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
    true
}

fn dispatch_doctor_if_requested(args: &PagerArgs) -> bool {
    let Some(Command::Doctor(doctor_args)) = &args.command else {
        return false;
    };
    if let Err(error) = pager::doctor_cmd::run(doctor_args.clone()) {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
    true
}

fn dispatch_du_if_requested(args: &PagerArgs) -> bool {
    let Some(Command::Du(du_args)) = &args.command else {
        return false;
    };
    if let Err(error) = pager::du_cmd::run(du_args.clone()) {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
    true
}

fn recover_previous_crashes(crash_dir: &std::path::Path) -> std::io::Result<()> {
    while let Some(report) = crash_handler::check_previous_crash(crash_dir)? {
        eprintln!("Grow previously crashed.");
        eprintln!("  Signal:  {}", report.signal_name);
        eprintln!("  Version: {}", report.app_version);
        eprintln!("  Report:  {}", report.report_path.display());
        eprintln!();
    }
    Ok(())
}

fn crash_handler_enabled_from(root: Option<&toml::Value>) -> bool {
    root.and_then(|r| r.get("cli")?.get("crash_handler")?.as_bool())
        .unwrap_or(true)
}

fn auto_update_pref_from(root: Option<&toml::Value>) -> Option<bool> {
    root?.get("cli")?.get("auto_update")?.as_bool()
}

fn load_auto_update_pref() -> Option<bool> {
    config::load_effective_config_disk_only()
        .ok()
        .and_then(|root| auto_update_pref_from(Some(&root)))
}

fn channel_pref_from(root: Option<&toml::Value>) -> Option<String> {
    root?.get("cli")?.get("channel")?.as_str().map(str::to_owned)
}

fn resolve_launch_permission_mode_from(
    flag: Option<&str>,
    root: Option<&toml::Value>,
) -> PermissionMode {
    if let Some(raw) = flag
        && let Some(m) = PermissionMode::from_canonical(raw)
    {
        return m;
    }
    root.and_then(|r| {
        r.get("permissions")
            .and_then(|p| p.get("default_mode").or_else(|| p.get("mode")))
            .and_then(|v| v.as_str())
            .and_then(PermissionMode::from_canonical)
    })
    .unwrap_or(PermissionMode::Ask)
}

fn main() {
    if let Some(code) = pager::app::agent_view::mermaid_worker::maybe_run_render_subprocess() {
        std::process::exit(code);
    }
    let args = PagerArgs::parse_cli();
    if dispatch_version_if_requested(&args)
        || dispatch_doctor_if_requested(&args)
        || dispatch_du_if_requested(&args)
    {
        return;
    }
    pager_minimal::install();
    #[cfg(all(feature = "jemalloc", unix))]
    {
        pager::memory_release::install_release_hook(purge_jemalloc_retained_pages);
        pager::memory_trace::install_allocator_stats_provider(jemalloc_allocator_stats);
        pager::memory_trace::install_allocator_dump_provider(jemalloc_stats_dump);
    }

    let paths = config::grow_paths();
    let _ = paths.ensure_layout();
    pager::memory_trace::start(paths.memtrace_dir());
    raise_fd_limit();
    pager::docs::extract_user_guide_docs(paths.root());
    crash_handler::install_terminal_restore_only();

    // Parse effective config once and thread it into `async_main` / `pager::app::run_with_preloaded_config`
    // so startup avoids re-reading and re-parsing `config.toml` across CLI and TUI layers.
    let preloaded_raw_config = config::load_effective_config_disk_only().ok();

    if crash_handler_enabled_from(preloaded_raw_config.as_ref()) {
        let crash_dir = paths.crash_dir();
        let recovery_blocked = match recover_previous_crashes(&crash_dir) {
            Ok(()) => false,
            Err(err) => {
                eprintln!(
                    "warning: previous crash evidence was preserved in {} but could not be recovered into a report: {err}",
                    crash_dir.display()
                );
                eprintln!(
                    "warning: crash capture is disabled for this session while recovery is blocked"
                );
                true
            }
        };
        if !recovery_blocked
            && !crash_handler::install(crash_handler::CrashHandlerConfig {
                app_version: env!("VERSION_WITH_COMMIT").to_string(),
                crash_dir: crash_dir.clone(),
            })
        {
            eprintln!(
                "warning: crash handler enabled but failed to install (check permissions on {})",
                crash_dir.display()
            );
        }
    }

    let workers = cli_worker_threads();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers.get())
        .enable_all()
        .build()
        .unwrap_or_else(|e| {
            eprintln!("grow: failed to start tokio runtime with {workers} workers: {e}");
            shutdown_and_flush_diagnostics(1);
        });
    let result = run_and_shutdown(
        runtime,
        async_main(args, preloaded_raw_config),
        RUNTIME_SHUTDOWN_GRACE,
    );
    diagnostics::debug_log::flush();
    if let Err(e) = result {
        tty_utils::restore_native_stderr();
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

async fn async_main(args: PagerArgs, preloaded_raw_config: Option<toml::Value>) -> Result<()> {
    diagnostics::tls::install_ring_provider_once();
    let cwd_changed = args.cwd.is_some();
    let mut args = args.apply_cwd()?;
    // Reload effective config only if `--cwd` changed the working directory
    // (project-local `.grow/config.toml` may differ); otherwise reuse the
    // already-parsed startup config.
    let raw_config = if cwd_changed {
        config::load_effective_config_disk_only().ok()
    } else {
        preloaded_raw_config
    };

    if let Some(ref path) = args.debug_file {
        unsafe {
            std::env::set_var("GROW_DEBUG_LOG", path);
            std::env::remove_var("GROW_LOG_FILE");
        }
    }
    if args.debug || args.debug_file.is_some() {
        let set_if_unset = |k: &str, v: &str| {
            if std::env::var_os(k).is_none() {
                unsafe { std::env::set_var(k, v) };
            }
        };
        set_if_unset("GROW_DEBUG_LOG", "1");
        set_if_unset("GROW_HOOKS_LOG", "1");
    }

    if let Some(Command::Completions { shell }) = &args.command {
        pager::completions_cmd::run(*shell);
        return Ok(());
    }
    if let Some(Command::Wrap(ref wrap_args)) = args.command {
        return pager::wrap_cmd::run(wrap_args);
    }

    flag_dashboard_at_startup_if_requested(&mut args)?;
    let update_config = build_update_config(raw_config.as_ref());

    let is_session_launch = matches!(args.command, None | Some(Command::Dashboard));
    let mut preloaded_runtime_cfg: Option<grow_runtime::config::RuntimeConfig> = None;
    let effective_cwd = args.cwd.clone().or_else(|| std::env::current_dir().ok());
    if is_session_launch {
        if args.trust
            && let Some(ref dir) = effective_cwd
        {
            grow_runtime::trust::grant_folder_trust(dir);
        }
        args.pin_local_resume_target()?;
        let saved_profile = args.saved_resume_profile();
        let sandbox_profile_arg = match args.startup_sandbox_profile(saved_profile.as_deref()) {
            pager::app::cli::SandboxStartup::Apply(profile) => profile,
            pager::app::cli::SandboxStartup::Conflict { requested, saved } => {
                eprintln!(
                    "error: cannot resume this session under sandbox profile '{requested}' — \
                     it was created with '{saved}'. Omit --sandbox to resume with '{saved}', \
                     or start a new session to use '{requested}'."
                );
                std::process::exit(1);
            }
        };
        let startup_cfg = match grow_runtime::config::RuntimeConfig::load(effective_cwd.as_deref()) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!(
                    "error: failed to load configuration before applying sandbox: {err}\n\
                     Refusing to start because a malformed configuration could disable sandbox protection."
                );
                std::process::exit(1);
            }
        };
        grow_runtime::config::apply_sandbox_for_startup(
            sandbox_profile_arg.as_deref(),
            effective_cwd.as_deref(),
            &startup_cfg,
        );
        preloaded_runtime_cfg = Some(startup_cfg);
    }

    if let Some(command) = args.command.take() {
        match command {
            Command::Version { json } => {
                if json {
                    let payload = serde_json::json!({
                        "currentVersion": env!("VERSION_WITH_COMMIT"),
                        "channel": update::channel_name().unwrap_or("unknown"),
                    });
                    println!("{}", serde_json::to_string(&payload)?);
                } else {
                    write_version(&mut std::io::stdout().lock(), update::channel_label())?;
                }
                return Ok(());
            }
            Command::Doctor(_) | Command::Du(_) => {
                unreachable!("doctor/du consumed before runtime startup")
            }
            Command::Mcp(mcp_args) => {
                init_tracing_simple("cli");
                return pager::mcp_cmd::run(mcp_args).await;
            }
            Command::Models => {
                init_tracing_simple("cli");
                return pager::models::list_available_models().await;
            }
            Command::Worktree(worktree_args) => {
                init_tracing_simple("cli");
                return pager::worktree_cmd::run(worktree_args).await;
            }
            Command::Sessions(sessions_args) => {
                init_tracing_simple("cli");
                return pager::sessions_cmd::run(sessions_args).await;
            }
            Command::Export(export_args) => {
                init_tracing_simple("cli");
                return pager::export_cmd::run(export_args);
            }
            Command::Replay(replay_args) => {
                return pager::replay_cmd::run(replay_args);
            }
            Command::Trace(trace_args) => {
                init_tracing_simple("cli");
                return pager::trace_cmd::run(trace_args).await;
            }
            Command::Trajectory(trajectory_args) => {
                init_tracing_simple("cli");
                return pager::trajectory_cmd::run(trajectory_args).await;
            }
            Command::Update {
                check,
                json,
                force_reinstall,
                version,
                alpha,
                stable,
                enterprise,
            } => {
                init_tracing_simple("cli");
                let channel_switch = get_channel_switch(alpha, stable, enterprise);
                return run_update_command(
                    check,
                    json,
                    force_reinstall,
                    version,
                    channel_switch,
                    &update_config,
                )
                .await;
            }
            Command::Wrap(ref wrap_args) => {
                return pager::wrap_cmd::run(wrap_args);
            }
            Command::Completions { shell } => {
                pager::completions_cmd::run(shell);
                return Ok(());
            }
            Command::Dashboard => {
                args.command = Some(Command::Dashboard);
                flag_dashboard_at_startup_if_requested(&mut args)?;
            }
        }
    }

    let headless_prompt = pager::headless::HeadlessPrompt::from_args(
        args.single.as_deref(),
        args.prompt_json.as_deref(),
        args.prompt_file.as_deref(),
    )?;
    if let Some(prompt) = headless_prompt {
        init_tracing_simple(HEADLESS_ENTRYPOINT);
        enforce_version_policy_or_exit();
        let permission_mode_override = args
            .permission_mode_flag
            .as_deref()
            .and_then(grow_runtime::PermissionMode::from_canonical);
        let permission_mode = resolve_launch_permission_mode_from(
            args.permission_mode_flag.as_deref(),
            raw_config.as_ref(),
        );
        let json_schema = args
            .json_schema
            .as_deref()
            .map(pager::headless::parse_json_schema)
            .transpose()?;
        if json_schema.is_some() && args.output_format == pager::headless::OutputFormat::Plain {
            args.output_format = pager::headless::OutputFormat::Json;
        }
        return pager::headless::run_single_turn(
            prompt,
            args.verbatim,
            pager::headless::HeadlessOptions {
                session_id: args.session_id.clone(),
                resume: args.resume_session,
                resume_title_pinned: args.resume_target_pinned,
                cwd: args.cwd,
                permission_mode,
                permission_mode_override,
                trust: args.trust,
                output_format: args.output_format,
                include_partial_messages: args.include_partial_messages,
                json_schema,
                model: args.model,
                rules: args.rules,
                continue_last_session: args.continue_last_session,
                fork_session: args.fork_session,
                worktree: args.worktree,
                restore_code: args.restore_code,
                agent: args.agent.clone(),
                agents_json: args.agents_json.clone(),
                cli_tools: args.cli_tools.clone(),
                cli_disallowed_tools: args.cli_disallowed_tools.clone(),
                allow_rules: args.allow_rules.clone(),
                deny_rules: args.deny_rules.clone(),
                max_turns: args.max_turns,
                reasoning_effort: args.reasoning_effort.clone(),
                wait_for_background: !args.no_wait_for_background,
                background_wait_timeout: std::time::Duration::from_secs(
                    args.background_wait_timeout_secs,
                ),
            },
        )
        .await;
    }

    enforce_version_policy_or_exit();
    type UpdateWaitHandle = tokio::task::JoinHandle<std::io::Result<std::process::ExitStatus>>;
    let bg_update_wait: std::sync::Arc<tokio::sync::Mutex<Option<UpdateWaitHandle>>> =
        std::sync::Arc::new(tokio::sync::Mutex::new(None));
    let bg_update_rx: Option<tokio::sync::oneshot::Receiver<Option<auto_update::UpdateAvailable>>> =
        if should_check_for_updates(args.no_auto_update) {
            let update_config = update_config.clone();
            let wait_slot = bg_update_wait.clone();
            let auto_update_pref = auto_update_pref_from(raw_config.as_ref());
            let (tx, rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                let check =
                    auto_update::check_update_background(&update_config, auto_update_pref).await;
                if let Some(mut child) = check.download {
                    *wait_slot.lock().await = Some(tokio::spawn(async move { child.wait().await }));
                }
                let _ = tx.send(check.update);
            });
            Some(rx)
        } else {
            None
        };

    let preloaded = match (raw_config, preloaded_runtime_cfg) {
        (_, Some(cfg)) => Some((cfg.raw.clone(), Some(cfg))),
        (Some(raw), None) => Some((raw, None)),
        (None, None) => None,
    };
    let result = pager::app::run_with_preloaded_config(args, bg_update_rx, preloaded).await;
    sandbox::flush();
    match result {
        Ok(true) => {
            let adopted = bg_update_wait.lock().await.take();
            if finish_update_on_exit(adopted, &update_config).await {
                auto_update::restart_grow()
                    .context("update installed but Grow could not restart")?;
            } else {
                eprintln!("Update did not complete. Run `grow update` to retry.");
            }
            Ok(())
        }
        Ok(false) => Ok(()),
        Err(e) => Err(e),
    }
}

async fn finish_update_on_exit(
    adopted: Option<tokio::task::JoinHandle<std::io::Result<std::process::ExitStatus>>>,
    update_config: &UpdateConfig,
) -> bool {
    let run_blocking = |reason: Option<String>| async move {
        if let Some(reason) = reason {
            eprintln!("{reason}");
        }
        auto_update::run_update_if_available(
            auto_update::UpdateRunMode::Blocking,
            false,
            update_config,
            load_auto_update_pref(),
        )
        .await
        .is_ok()
    };
    match adopted {
        Some(handle) => {
            eprintln!("Waiting for the update download to finish...");
            match handle.await {
                Ok(Ok(status)) if status.success() => true,
                Ok(Ok(status)) => {
                    run_blocking(Some(format!(
                        "Background update exited with {status}; retrying..."
                    )))
                    .await
                }
                Ok(Err(e)) => {
                    run_blocking(Some(format!(
                        "Could not wait for the background update ({e}); retrying..."
                    )))
                    .await
                }
                Err(join_err) => {
                    run_blocking(Some(format!(
                        "Background update waiter failed ({join_err}); retrying..."
                    )))
                    .await
                }
            }
        }
        None => run_blocking(None).await,
    }
}

fn build_update_config(raw_config: Option<&toml::Value>) -> UpdateConfig {
    let mut config = UpdateConfig::default();
    if let Some(ch) = channel_pref_from(raw_config) {
        config.channel = ch;
    }
    config
}

async fn apply_channel_switch(channel_switch: Option<&str>, update_config: &mut UpdateConfig) {
    if let Some(channel) = channel_switch
        && update_config.channel != channel
    {
        let _ = persist_user_toml_setting(&["cli", "channel"], channel.into()).await;
        update_config.channel = channel.to_owned();
        eprintln!("Switched to {} channel.", channel);
    }
}

fn should_check_for_updates(no_auto_update_flag: bool) -> bool {
    if cfg!(debug_assertions) {
        return false;
    }
    if no_auto_update_flag {
        return false;
    }
    !std::env::var_os("GROW_DISABLE_AUTOUPDATER")
        .is_some_and(|v| env_flag_enabled(&v.to_string_lossy()))
}

fn get_channel_switch(alpha: bool, stable: bool, enterprise: bool) -> Option<&'static str> {
    if alpha {
        Some("alpha")
    } else if stable {
        Some("stable")
    } else if enterprise {
        Some("enterprise")
    } else {
        None
    }
}

async fn run_update_command(
    check: bool,
    json: bool,
    force_reinstall: bool,
    version: Option<String>,
    channel_switch: Option<&str>,
    base_update_config: &UpdateConfig,
) -> Result<()> {
    if json && !check {
        anyhow::bail!("--json requires --check");
    }
    let mut update_config = base_update_config.clone();
    if check {
        if version.is_some() {
            anyhow::bail!("--version cannot be used with --check");
        }
        apply_channel_switch(channel_switch, &mut update_config).await;
        let status = auto_update::check_update_status(&update_config, load_auto_update_pref()).await;
        auto_update::print_update_status(&status, json)?;
        return Ok(());
    }
    if let Some(ref v) = version
        && semver::Version::parse(v).is_err()
    {
        anyhow::bail!(
            "'{}' is not a valid version. Expected semver like 3.0.0",
            v
        );
    }
    apply_channel_switch(channel_switch, &mut update_config).await;
    let disable_auto_update = async {
        let _ = persist_user_toml_setting(&["cli", "auto_update"], false.into()).await;
        Ok(())
    };
    let _ = auto_update::run_update(
        force_reinstall,
        version.as_deref(),
        channel_switch.is_some(),
        &update_config,
        disable_auto_update,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod pb05_tests {
    use super::recover_previous_crashes;

    fn crash_bytes(version: &str) -> Vec<u8> {
        use crash_handler::format::{self, writer};
        let mut bytes = vec![0; format::MAX_FILE_SIZE];
        let mut field = [0; format::VERSION_STRING_LEN];
        field[..version.len()].copy_from_slice(version.as_bytes());
        let len =
            unsafe { writer::write_header(&mut bytes, 6, 1, 0, 4242, 1_700_000_000, 0, &field) };
        bytes.truncate(len);
        bytes
    }

    #[test]
    fn startup_crash_recovery_drains_multiple_captures() {
        let dir = tempfile::tempdir().unwrap();
        for (name, version) in [
            ("capture-AAAAAAAAAAAAAAAA.bin", "startup-A"),
            ("capture-BBBBBBBBBBBBBBBB.bin", "startup-B"),
        ] {
            std::fs::write(dir.path().join(name), crash_bytes(version)).unwrap();
        }
        recover_previous_crashes(dir.path()).unwrap();
        assert!(!dir.path().join("capture-AAAAAAAAAAAAAAAA.bin").exists());
        assert!(!dir.path().join("capture-BBBBBBBBBBBBBBBB.bin").exists());
        assert_eq!(
            std::fs::read_dir(dir.path().join("history"))
                .unwrap()
                .count(),
            2
        );
    }

    #[test]
    fn startup_crash_recovery_stops_on_error_and_preserves_pending_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("capture-AAAAAAAAAAAAAAAA.bin");
        let second = dir.path().join("capture-BBBBBBBBBBBBBBBB.bin");
        let raw = crash_bytes("pending-B");
        std::fs::write(&first, b"malformed evidence").unwrap();
        std::fs::write(&second, &raw).unwrap();
        let error = recover_previous_crashes(dir.path()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&first).unwrap(), b"malformed evidence");
        assert_eq!(std::fs::read(&second).unwrap(), raw);
        assert!(!dir.path().join("last-crash-report.txt").exists());
    }
}
