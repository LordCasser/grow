use std::path::PathBuf;

pub mod info;

pub use info::Info;

/// Return the per-session Grow host/tool artifact directory
/// (`$GROW_HOME/state/session-files/<id>/`), strictly separated from the pure engine volume.
pub fn session_dir(info: &Info) -> PathBuf {
    config::grow_paths().session_files_dir(&info.id)
}
