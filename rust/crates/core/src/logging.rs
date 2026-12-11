use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::redact::Redactor;

pub const DEFAULT_MAX_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug)]
pub struct LogFile {
    path: PathBuf,
    max_bytes: u64,
    redactor: Redactor,
}

impl LogFile {
    /// Creates a single-writer log sink with the Swift-matching 5 MiB limit.
    ///
    /// `LogFile` is not synchronized. Keep one owner (and therefore one
    /// writer) and route concurrent producers through a bounded queue if the
    /// shell ever needs multi-producer logging.
    pub fn new(path: impl Into<PathBuf>, redactor: Redactor) -> Self {
        Self {
            path: path.into(),
            max_bytes: DEFAULT_MAX_BYTES,
            redactor,
        }
    }

    pub fn with_max_bytes(path: impl Into<PathBuf>, max_bytes: u64, redactor: Redactor) -> Self {
        Self {
            path: path.into(),
            max_bytes,
            redactor,
        }
    }

    /// Appends one redacted line, rotating first when this write would exceed
    /// `max_bytes`.
    ///
    /// Write failures are returned rather than panicking. A line longer than
    /// `max_bytes` is still redacted and written after rotation; splitting a
    /// single logical line would create misleading partial log records.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let clean = self.redactor.redact(line);
        let bytes = format!("{clean}\n").into_bytes();
        self.ensure_parent_directory()?;

        let (file_exists, current_size) = match fs::metadata(&self.path) {
            Ok(metadata) => (true, metadata.len()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (false, 0),
            Err(error) => return Err(error),
        };
        let next_size = current_size.saturating_add(bytes.len() as u64);
        if file_exists && next_size > self.max_bytes {
            self.rotate()?;
        }

        protect_existing(&self.path);
        let mut file = open_append(&self.path)?;
        file.write_all(&bytes)
    }

    fn ensure_parent_directory(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        Ok(())
    }

    fn rotate(&self) -> io::Result<()> {
        let backup = sibling(&self.path, ".1");
        let held_backup = sibling(&self.path, ".1.hold");
        let backup_exists = match fs::metadata(&backup) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };

        if backup_exists {
            match fs::remove_file(&held_backup) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            fs::rename(&backup, &held_backup)?;
        }

        if let Err(error) = fs::rename(&self.path, &backup) {
            // Best effort: the old backup remains in held_backup even if this
            // restore fails, so it is not discarded by a failed rotation.
            if backup_exists {
                let _ = fs::rename(&held_backup, &backup);
            }
            return Err(error);
        }

        let _ = fs::remove_file(&held_backup);
        Ok(())
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(unix)]
fn open_append(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// Best effort so permission repair cannot make logging unavailable.
#[cfg(unix)]
fn protect_existing(path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn protect_existing(_path: &Path) {}
