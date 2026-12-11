//! Pure platform path resolution.
//!
//! The shell owns environment access and passes the collected variables here.
//! Keeping this module free of `std::env` makes Windows behavior testable on
//! every development platform.

use std::{collections::BTreeMap, path::PathBuf};

use thiserror::Error;

pub const DATA_DIR_OVERRIDE: &str = "GOFORBUDDY_DATA_DIR";
pub const LOG_DIR_OVERRIDE: &str = "GOFORBUDDY_LOG_DIR";

#[derive(Debug, Error)]
pub enum PathsError {
    #[error("缺少环境变量 {0}")]
    MissingEnvironmentVariable(&'static str),
}

#[derive(Debug, PartialEq, Eq)]
pub struct ResolvedPaths {
    pub config_dir: PathBuf,
    pub log_dir: PathBuf,
    pub workbuddy_models_path: PathBuf,
}

impl ResolvedPaths {
    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }
}

/// Resolve application paths for an explicit platform and environment map.
///
/// Windows requires `USERPROFILE` and whichever of `APPDATA` or
/// `LOCALAPPDATA` is needed by a non-overridden default; non-Windows requires
/// `HOME`. Blank required values are treated as missing.
/// `GOFORBUDDY_DATA_DIR` and `GOFORBUDDY_LOG_DIR` override the platform defaults
/// on both branches; blank override values are ignored. WorkBuddy's models path
/// intentionally has no override because its location is still pending Phase 0
/// confirmation.
pub fn resolve(
    is_windows: bool,
    environment: &BTreeMap<String, String>,
) -> Result<ResolvedPaths, PathsError> {
    if is_windows {
        let config_dir = match overridden(environment, DATA_DIR_OVERRIDE) {
            Some(path) => path,
            None => PathBuf::from(format!("{}\\GoForBuddy", required(environment, "APPDATA")?)),
        };
        let log_dir = match overridden(environment, LOG_DIR_OVERRIDE) {
            Some(path) => path,
            None => PathBuf::from(format!(
                "{}\\GoForBuddy\\logs",
                required(environment, "LOCALAPPDATA")?
            )),
        };
        let user_profile = required(environment, "USERPROFILE")?;

        // Compose these as strings rather than PathBuf::join so a non-Windows
        // host running cross-platform tests preserves the Windows layout.
        Ok(ResolvedPaths {
            config_dir,
            log_dir,
            workbuddy_models_path: PathBuf::from(format!(
                "{user_profile}\\.workbuddy\\models.json"
            )),
        })
    } else {
        let home = required(environment, "HOME")?;

        Ok(ResolvedPaths {
            config_dir: overridden(environment, DATA_DIR_OVERRIDE).unwrap_or_else(|| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("GoForBuddy")
            }),
            log_dir: overridden(environment, LOG_DIR_OVERRIDE).unwrap_or_else(|| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Logs")
                    .join("GoForBuddy")
            }),
            workbuddy_models_path: PathBuf::from(home).join(".workbuddy").join("models.json"),
        })
    }
}

fn required<'a>(
    environment: &'a BTreeMap<String, String>,
    name: &'static str,
) -> Result<&'a str, PathsError> {
    environment
        .get(name)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or(PathsError::MissingEnvironmentVariable(name))
}

fn overridden(environment: &BTreeMap<String, String>, name: &str) -> Option<PathBuf> {
    environment
        .get(name)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
}
