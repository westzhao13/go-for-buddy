//! Persisted application settings.
//!
//! The shell supplies the settings path so this module remains independent of
//! platform environment discovery.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

const TEMP_NAME_ATTEMPTS: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("settings.json is invalid: {0}")]
    Invalid(String),
    #[error("{0}")]
    Io(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    auto_write_work_buddy_config: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_write_work_buddy_config: true,
        }
    }
}

impl Settings {
    /// Loads settings from an injected path.
    ///
    /// A missing file resolves to the default without creating a file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, SettingsError> {
        let path = path.as_ref();
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(SettingsError::Io(format!(
                    "cannot read {}: {error}",
                    path.display()
                )))
            }
        };

        serde_json::from_slice(&data)
            .map_err(|error| SettingsError::Invalid(format!("cannot parse settings.json: {error}")))
    }

    pub fn auto_write_work_buddy_config(&self) -> bool {
        self.auto_write_work_buddy_config
    }

    /// Sets the auto-write toggle and persists it through an atomic replacement.
    pub fn set_auto_write_work_buddy_config(
        &mut self,
        path: impl AsRef<Path>,
        enabled: bool,
    ) -> Result<(), SettingsError> {
        self.auto_write_work_buddy_config = enabled;
        self.save(path)
    }

    /// Toggles the auto-write setting and persists it.
    pub fn toggle_auto_write_work_buddy_config(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<(), SettingsError> {
        self.set_auto_write_work_buddy_config(path, !self.auto_write_work_buddy_config)
    }

    /// Saves pretty JSON atomically using a same-directory temporary file.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), SettingsError> {
        let path = path.as_ref();
        let data = serde_json::to_vec_pretty(self)
            .map_err(|error| SettingsError::Invalid(format!("cannot encode settings: {error}")))?;
        write_atomic(path, &data)
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), SettingsError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                SettingsError::Io(format!("cannot create {}: {error}", parent.display()))
            })?;
        }
    }

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or_default();
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings.json");

    for attempt in 0..TEMP_NAME_ATTEMPTS {
        let temp = path.with_file_name(format!(".{file_name}.tmp-{unique}-{attempt}"));
        let mut file = match open_private(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(SettingsError::Io(format!(
                    "cannot create {}: {error}",
                    temp.display()
                )))
            }
        };
        if let Err(error) = file.write_all(data) {
            let _ = fs::remove_file(&temp);
            return Err(SettingsError::Io(format!(
                "cannot write {}: {error}",
                temp.display()
            )));
        }
        drop(file);

        match fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(SettingsError::Io(format!(
                    "cannot replace {}: {error}",
                    path.display()
                )));
            }
        }
    }

    Err(SettingsError::Io(format!(
        "cannot create a temporary file for {}",
        path.display()
    )))
}

#[cfg(unix)]
fn open_private(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_private(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new().create_new(true).write(true).open(path)
}
