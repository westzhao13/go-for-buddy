use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::PathBuf,
};

use crate::redact::redact;

pub const DEFAULT_MAX_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug)]
pub struct LogFile {
    path: PathBuf,
    max_bytes: u64,
}

impl LogFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }

    pub fn with_max_bytes(path: impl Into<PathBuf>, max_bytes: u64) -> Self {
        Self {
            path: path.into(),
            max_bytes,
        }
    }

    /// Appends one redacted line, rotating first when this write would exceed
    /// `max_bytes`.
    ///
    /// Write failures are returned rather than panicking. A line longer than
    /// `max_bytes` is still redacted and written after rotation; splitting a
    /// single logical line would create misleading partial log records.
    pub fn write_line(&mut self, line: &str, known_secrets: &[String]) -> io::Result<()> {
        let clean = redact(line, known_secrets);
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

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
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
        let mut backup_name = self.path.as_os_str().to_os_string();
        backup_name.push(".1");
        let backup = PathBuf::from(backup_name);

        match fs::remove_file(&backup) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(&self.path, &backup)
    }
}
