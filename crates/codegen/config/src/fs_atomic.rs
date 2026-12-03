//! Atomic durable file writes and cross-process config locking shared by local state
//! and configuration writers.

use std::path::Path;
use std::sync::Mutex;

static PROCESS_CONFIG_LOCK: Mutex<()> = Mutex::new(());

/// Atomic temp + `sync_all` + rename (with best-effort parent directory sync) so a torn
/// write or power loss cannot leave a half-written file.
///
/// The temp name is unique per writer (pid + counter) and opened with `create_new`, so
/// concurrent writers never collide. On Unix, `mode` is applied before writing any bytes
/// so the temp file and final file never exist with looser permissions.
pub fn write_atomically(
    final_path: &Path,
    contents: &str,
    mode: Option<u32>,
) -> std::io::Result<()> {
    write_bytes_atomically(final_path, contents.as_bytes(), mode)
}

/// Binary variant of [`write_atomically`].
pub fn write_bytes_atomically(
    final_path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static WRITE_NONCE: AtomicU64 = AtomicU64::new(0);

    let dir = final_path.parent().unwrap_or_else(|| Path::new("."));
    let name = final_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let nonce = WRITE_NONCE.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{name}.{}.{nonce}.tmp", std::process::id()));
    write_using_temp(final_path, &tmp, bytes, mode)
}

/// Atomically replace `final_path` while preserving its existing Unix permission bits
/// (or applying `default_new_mode`, e.g. `0o600`, when creating a new file).
///
/// Any metadata error other than `NotFound` fails closed without modifying `final_path`.
pub fn write_bytes_atomically_preserving_mode(
    final_path: &Path,
    bytes: &[u8],
    default_new_mode: u32,
) -> std::io::Result<()> {
    #[cfg(unix)]
    let effective_mode = {
        use std::os::unix::fs::PermissionsExt as _;
        match std::fs::metadata(final_path) {
            Ok(meta) => Some(meta.permissions().mode() & 0o777),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(default_new_mode),
            Err(err) => return Err(err),
        }
    };
    #[cfg(not(unix))]
    let effective_mode = {
        let _ = default_new_mode;
        None
    };
    write_bytes_atomically(final_path, bytes, effective_mode)
}

/// Serialize read-modify-write operations on `target_path` across both threads in this
/// process and concurrent Grow processes via an exclusive OS advisory lock on a sibling
/// `.{filename}.lock` file (created with `0600` permissions on Unix).
pub fn with_config_file_lock<R>(
    target_path: &Path,
    f: impl FnOnce() -> R,
) -> std::io::Result<R> {
    let _in_proc = PROCESS_CONFIG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let dir = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;

    let name = target_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_owned());
    let lock_path = dir.join(format!(".{name}.lock"));

    let mut open = std::fs::OpenOptions::new();
    open.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.mode(0o600);
    }
    let lock_file = open.open(&lock_path)?;
    lock_file.lock()?;
    let result = f();
    // Explicit unlock before dropping `_in_proc` so another thread never observes a
    // momentarily held OS lock after releasing the in-process mutex.
    let _ = lock_file.unlock();
    drop(lock_file);
    Ok(result)
}

/// Error returned by [`mutate_toml_file_atomically`].
#[derive(Debug, thiserror::Error)]
pub enum TomlMutateError {
    #[error("cannot read {path} before updating: {source}")]
    ReadIo {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("I/O error on {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot update {path}: existing TOML has syntax errors ({message}) — file left untouched")]
    InvalidExistingToml {
        path: std::path::PathBuf,
        message: String,
    },
    #[error("refusing to write invalid TOML to {path}: {message}")]
    InvalidGeneratedToml {
        path: std::path::PathBuf,
        message: String,
    },
    #[error("{0}")]
    Mutate(String),
}

impl TomlMutateError {
    pub fn io_error(&self) -> Option<&std::io::Error> {
        match self {
            Self::ReadIo { source, .. } | Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Locked, fail-closed, mode-preserving atomic read-modify-write for a TOML config file.
///
/// - Serializes mutations across threads and processes via [`with_config_file_lock`].
/// - Treats `NotFound` as an empty document; fails closed on any other read error or
///   TOML syntax error in the existing file without touching disk.
/// - Re-validates the mutated document with `toml::from_str::<toml::Value>` before
///   writing atomically (`0o600` default for new files; preserves existing Unix mode).
pub fn mutate_toml_file_atomically<R, F>(path: &Path, mutate: F) -> Result<R, TomlMutateError>
where
    F: FnOnce(&mut toml_edit::DocumentMut) -> Result<(bool, R), String>,
{
    mutate_toml_file_atomically_with_hooks(path, |_| {}, || {}, mutate)
}

/// Like [`mutate_toml_file_atomically`], invoking `before_write(bytes)` right before
/// atomic replacement and `on_write_error()` if replacement fails (used by echo guards).
pub fn mutate_toml_file_atomically_with_hooks<R, B, E, F>(
    path: &Path,
    before_write: B,
    on_write_error: E,
    mutate: F,
) -> Result<R, TomlMutateError>
where
    B: FnOnce(&[u8]),
    E: FnOnce(),
    F: FnOnce(&mut toml_edit::DocumentMut) -> Result<(bool, R), String>,
{
    with_config_file_lock(path, || -> Result<R, TomlMutateError> {
        let existing = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(source) => {
                return Err(TomlMutateError::ReadIo {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let mut doc = existing
            .parse::<toml_edit::DocumentMut>()
            .map_err(|err| TomlMutateError::InvalidExistingToml {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;

        let (dirty, result) = mutate(&mut doc).map_err(TomlMutateError::Mutate)?;
        if !dirty {
            return Ok(result);
        }

        let serialized = doc.to_string();
        toml::from_str::<toml::Value>(&serialized).map_err(|err| {
            TomlMutateError::InvalidGeneratedToml {
                path: path.to_path_buf(),
                message: err.to_string(),
            }
        })?;

        let bytes = serialized.into_bytes();
        before_write(&bytes);
        if let Err(source) = write_bytes_atomically_preserving_mode(path, &bytes, 0o600) {
            on_write_error();
            return Err(TomlMutateError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
        Ok(result)
    })
    .map_err(|source| TomlMutateError::Io {
        path: path.to_path_buf(),
        source,
    })?
}

fn write_using_temp(
    final_path: &Path,
    tmp: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    // Creation failure gives us no ownership of this path. In particular,
    // never remove another writer's file after an AlreadyExists error.
    let mut file = options.open(tmp)?;
    let write_res = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    let result = write_res.and_then(|()| std::fs::rename(tmp, final_path));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
        return result;
    }
    if let Some(parent) = final_path.parent().filter(|p| !p.as_os_str().is_empty())
        && let Ok(dir) = std::fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collision_preserves_unowned_temp_and_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        let tmp = dir.path().join("colliding.tmp");
        std::fs::write(&path, "previous").unwrap();
        std::fs::write(&tmp, "owned elsewhere").unwrap();
        let error = write_using_temp(&path, &tmp, b"next", None).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous");
        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), "owned elsewhere");
    }

    #[test]
    fn publication_failure_removes_only_created_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("previous"), "keep").unwrap();
        let tmp = dir.path().join("owned.tmp");
        assert!(write_using_temp(&path, &tmp, b"next", None).is_err());
        assert!(!tmp.exists());
        assert_eq!(
            std::fs::read_to_string(path.join("previous")).unwrap(),
            "keep"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn public_writer_replaces_complete_state_with_requested_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state");
        std::fs::write(&path, "long previous state").unwrap();
        write_atomically(&path, "new", Some(0o600)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn preserving_mode_defaults_new_file_to_0600_and_retains_existing_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");

        write_bytes_atomically_preserving_mode(&path, b"[ui]\n", 0o600).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_bytes_atomically_preserving_mode(&path, b"[ui]\ncompact = true\n", 0o600).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[test]
    fn config_file_lock_serializes_concurrent_writers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counter.txt");
        std::fs::write(&path, "0").unwrap();

        std::thread::scope(|s| {
            for _ in 0..8 {
                let p = path.clone();
                s.spawn(move || {
                    for _ in 0..10 {
                        with_config_file_lock(&p, || {
                            let cur: usize =
                                std::fs::read_to_string(&p).unwrap().trim().parse().unwrap();
                            write_bytes_atomically_preserving_mode(
                                &p,
                                format!("{}", cur + 1).as_bytes(),
                                0o600,
                            )
                            .unwrap();
                        })
                        .unwrap();
                    }
                });
            }
        });

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "80");
    }
}
