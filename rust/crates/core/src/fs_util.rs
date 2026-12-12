//! Internal filesystem and loopback utilities shared across `goforbuddy-core`.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const TEMP_NAME_ATTEMPTS: usize = 8;
pub(crate) const RENAME_RETRIES: usize = 3;
pub(crate) const RENAME_RETRY_DELAY: Duration = Duration::from_millis(50);

#[cfg(windows)]
const ERROR_SHARING_VIOLATION: i32 = 32;

pub(crate) fn is_loopback_host(host: &str) -> bool {
    let normalized = host
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    normalized == "127.0.0.1" || normalized == "localhost" || normalized == "::1"
}

pub(crate) fn is_retryable_rename_error(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION) {
        return true;
    }
    false
}

pub(crate) fn rename_with_retries(
    mut rename: impl FnMut() -> io::Result<()>,
    mut wait: impl FnMut(Duration),
) -> io::Result<()> {
    for attempt in 0..=RENAME_RETRIES {
        match rename() {
            Ok(()) => return Ok(()),
            Err(error) if attempt < RENAME_RETRIES && is_retryable_rename_error(&error) => {
                wait(RENAME_RETRY_DELAY);
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("rename retry loop always returns")
}

#[cfg(unix)]
pub(crate) fn open_private(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
pub(crate) fn open_private(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new().create_new(true).write(true).open(path)
}

pub(crate) fn write_atomic(path: &Path, data: &[u8], default_name: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
    }

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or_default();
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(default_name);

    for attempt in 0..TEMP_NAME_ATTEMPTS {
        let temp = path.with_file_name(format!(".{file_name}.tmp-{unique}-{attempt}"));
        let mut file = match open_private(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("cannot create {}: {error}", temp.display()));
            }
        };
        if let Err(error) = file.write_all(data) {
            let _ = fs::remove_file(&temp);
            return Err(format!("cannot write {}: {error}", temp.display()));
        }
        drop(file);

        if let Err(error) = rename_with_retries(|| fs::rename(&temp, path), thread::sleep) {
            let _ = fs::remove_file(&temp);
            return Err(format!("cannot replace {}: {error}", path.display()));
        }
        return Ok(());
    }

    Err(format!(
        "cannot create a temporary file for {}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_denied_rename_retries_three_times_then_fails() {
        let mut attempts = 0;
        let mut delays = Vec::new();

        let error = rename_with_retries(
            || {
                attempts += 1;
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            },
            |delay| delays.push(delay),
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(attempts, 4);
        assert_eq!(delays, vec![Duration::from_millis(50); 3]);
    }
}
