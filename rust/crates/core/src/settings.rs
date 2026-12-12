//! Persisted application settings.
//!
//! The shell supplies the settings path so this module remains independent of
//! platform environment discovery.

use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};

use crate::fs_util;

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

    /// Sets the auto-write toggle only if the atomic replacement succeeds.
    pub fn set_auto_write_work_buddy_config(
        &mut self,
        path: impl AsRef<Path>,
        enabled: bool,
    ) -> Result<(), SettingsError> {
        let mut updated = self.clone();
        updated.auto_write_work_buddy_config = enabled;
        updated.save(path)?;
        *self = updated;
        Ok(())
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
    fs_util::write_atomic(path, data, "settings.json").map_err(SettingsError::Io)
}
