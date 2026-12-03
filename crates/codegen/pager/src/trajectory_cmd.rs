use std::net::SocketAddr;

use anyhow::Context;
use grow_runtime::storage::{list_sessions_in, session_volume_dir_in};
use grow_runtime::trajectory::start_trajectory_server_at;

#[derive(Debug, clap::Args, Clone)]
pub struct TrajectoryArgs {
    /// Session ID. Defaults to the most recent primary session for the current directory.
    pub session_id: Option<String>,
    /// Local address for the debug server; port 0 chooses an available port.
    #[arg(long, default_value = "127.0.0.1:0")]
    pub bind: SocketAddr,
    /// Print the URL without opening the system browser.
    #[arg(long)]
    pub no_open: bool,
}

pub async fn run(args: TrajectoryArgs) -> anyhow::Result<()> {
    let home = config::grow_home();
    let session_id = match args.session_id {
        Some(id) => id,
        None => {
            let cwd = std::env::current_dir().context("failed to resolve current directory")?;
            list_sessions_in(&home, Some(&cwd))?
                .into_iter()
                .next()
                .map(|entry| entry.meta.id)
                .context("no primary Grow session exists for the current directory")?
        }
    };
    let volume_dir = session_volume_dir_in(&home, &session_id)?;
    if !volume_dir.is_dir() {
        anyhow::bail!("Session '{session_id}' not found");
    }

    let handle = start_trajectory_server_at(&session_id, &volume_dir, args.bind).await?;
    eprintln!("Trajectory for {session_id}: {}", handle.url);
    if !args.no_open && !crate::link_opener::open_url(&handle.url) {
        eprintln!("Could not open a browser; open the URL manually.");
    }
    eprintln!("Press Ctrl+C to stop the trajectory viewer.");
    tokio::signal::ctrl_c().await?;
    Ok(())
}
