//! WorkBuddy models.json adapter.
//!
//! WorkBuddy may normalize models.json to either `{"models": [...]}` or a
//! top-level array. Writes preserve whichever shape is already present; a new
//! file uses the object shape.
//!
//! The adapter assumes a single writer, matching the Swift application. It
//! does not attempt cross-process locking.

use std::{
    fmt,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chrono::Utc;
use serde::Serialize;
use serde_json::{Map, Value};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    models::ModelInfo,
    provider::{ProviderKind, ProviderProfile},
    settings::Settings,
};

const DISPLAY_NAME_LIMIT: usize = 24;
const BACKUP_LIMIT: usize = 5;
const MODELS_BYTES_LIMIT: u64 = 32 * 1024 * 1024;
const TEMP_NAME_ATTEMPTS: usize = 8;
const BACKUP_NAME_ATTEMPTS: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum WorkBuddyError {
    #[error("未安装 WorkBuddy，代理未启动；请先安装 WorkBuddy")]
    NotInstalled,
    #[error("本次没有可用模型，未改动 models.json")]
    NoAvailableModels,
    #[error("WorkBuddy 配置文件结构无效")]
    InvalidFile,
    #[error("WorkBuddy 配置文件不存在")]
    MissingConfig,
    #[error("当前配置里没有 Go for Buddy 写入的模型条目")]
    NothingManaged,
    #[error("供应商不在托管列表，已取消写入 WorkBuddy")]
    UnmanagedProvider,
    #[error("WorkBuddy 配置已替换，但读回校验失败")]
    ReadbackMismatch {
        #[source]
        source: Option<io::Error>,
    },
    #[error("WorkBuddy 配置文件过大：{size} 字节，上限 {limit} 字节")]
    FileTooLarge { size: u64, limit: u64 },
    #[error("无法创建 WorkBuddy 备份文件")]
    BackupCollision,
    #[error("无法创建 WorkBuddy 临时文件")]
    TemporaryFileCollision,
    #[error("无法访问 WorkBuddy 配置文件：{message}")]
    Io {
        message: String,
        #[source]
        source: io::Error,
    },
}

/// Returns whether any shell-supplied WorkBuddy application/config path exists.
pub fn is_installed<I, P>(candidates: I) -> bool
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    candidates
        .into_iter()
        .any(|candidate| candidate.as_ref().exists())
}

/// Requires at least one shell-supplied WorkBuddy path to exist.
pub fn require_installed<I, P>(candidates: I) -> Result<(), WorkBuddyError>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    if is_installed(candidates) {
        Ok(())
    } else {
        Err(WorkBuddyError::NotInstalled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkBuddyReport {
    pub written: usize,
    pub preserved: usize,
    pub backup_path: Option<PathBuf>,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct WorkBuddyEntry {
    api_key: String,
    id: String,
    name: String,
    provider_id: String,
    supports_images: bool,
    supports_tool_call: bool,
    url: String,
    vendor: String,
}

pub struct WorkBuddyConfig {
    path: PathBuf,
    managed_providers: Vec<ProviderProfile>,
}

impl fmt::Debug for WorkBuddyConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkBuddyConfig")
            .field("path", &self.path)
            .field("managed_provider_count", &self.managed_providers.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileShape {
    ObjectWithModels,
    TopLevelArray,
}

impl FileShape {
    fn payload(self, rows: Vec<Value>) -> Value {
        match self {
            Self::ObjectWithModels => {
                let mut object = Map::new();
                object.insert("models".to_string(), Value::Array(rows));
                Value::Object(object)
            }
            Self::TopLevelArray => Value::Array(rows),
        }
    }
}

struct ExistingDocument {
    rows: Vec<Value>,
    shape: FileShape,
}

impl WorkBuddyConfig {
    /// Creates an adapter with an injected path and managed-provider list.
    ///
    /// The core module never expands `~`, `%USERPROFILE%`, or environment
    /// variables itself; the shell supplies the concrete path.
    pub fn new(path: impl Into<PathBuf>, managed_providers: Vec<ProviderProfile>) -> Self {
        Self {
            path: path.into(),
            managed_providers,
        }
    }

    /// Replaces the active provider's managed rows and preserves foreign rows.
    ///
    /// `profile` must be one of the injected managed providers. This keeps
    /// write and restore ownership symmetric: every row written here can be
    /// removed by `restore`.
    pub fn write(
        &self,
        models: &[ModelInfo],
        profile: &ProviderProfile,
        port: u16,
    ) -> Result<WorkBuddyReport, WorkBuddyError> {
        if models.is_empty() {
            return Err(WorkBuddyError::NoAvailableModels);
        }
        if !self
            .managed_providers
            .iter()
            .any(|managed| managed.id == profile.id)
        {
            return Err(WorkBuddyError::UnmanagedProvider);
        }

        let existing = self.existing_document()?;
        let (foreign, shape) = match existing {
            None => (Vec::new(), FileShape::ObjectWithModels),
            Some(document) => {
                let shape = document.shape;
                let foreign = document
                    .rows
                    .into_iter()
                    .filter(|row| !is_managed(row, std::slice::from_ref(profile)))
                    .collect::<Vec<_>>();
                (foreign, shape)
            }
        };
        let backup_path = self.backup_if_needed()?;
        let preserved = foreign.len();
        let ours: Vec<Value> = models
            .iter()
            .map(|model| serde_json::to_value(make_entry(model, profile, port)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| WorkBuddyError::InvalidFile)?;
        let mut rows = ours;
        rows.extend(foreign);

        let payload = shape.payload(rows);
        let data = serde_json::to_vec_pretty(&payload).map_err(|_| WorkBuddyError::InvalidFile)?;
        write_atomic(&self.path, &data)?;
        self.validate_readback(&payload)?;

        Ok(WorkBuddyReport {
            written: models.len(),
            preserved,
            backup_path,
            path: self.path.clone(),
        })
    }

    /// Returns whether any row belongs to the injected managed providers.
    ///
    /// Like the Swift menu path, invalid or missing files report `false` rather
    /// than propagating an error.
    pub fn has_managed_entries(&self) -> bool {
        self.existing_document()
            .ok()
            .flatten()
            .is_some_and(|document| {
                document
                    .rows
                    .iter()
                    .any(|row| is_managed(row, &self.managed_providers))
            })
    }

    /// Removes every managed row while preserving all foreign rows.
    ///
    /// This is not a backup replay: it removes Go for Buddy's current footprint
    /// and leaves rows owned by other tools untouched.
    pub fn restore(&self) -> Result<usize, WorkBuddyError> {
        let document = self
            .existing_document()?
            .ok_or(WorkBuddyError::MissingConfig)?;
        let row_count = document.rows.len();
        let shape = document.shape;
        let foreign: Vec<Value> = document
            .rows
            .into_iter()
            .filter(|row| !is_managed(row, &self.managed_providers))
            .collect();
        let removed = row_count - foreign.len();
        if removed == 0 {
            return Err(WorkBuddyError::NothingManaged);
        }

        self.backup_if_needed()?;
        let payload = shape.payload(foreign);
        let data = serde_json::to_vec_pretty(&payload).map_err(|_| WorkBuddyError::InvalidFile)?;
        write_atomic(&self.path, &data)?;
        self.validate_readback(&payload)?;

        Ok(removed)
    }

    /// Reads one of WorkBuddy's two accepted document shapes.
    ///
    /// Extra top-level keys are intentionally not preserved. The Swift adapter
    /// also rebuilds the object with only `"models"`, so retaining those keys
    /// here would diverge from WorkBuddy's observed behavior.
    fn existing_document(&self) -> Result<Option<ExistingDocument>, WorkBuddyError> {
        let Some(data) = read_if_exists(&self.path)? else {
            return Ok(None);
        };
        let value: Value =
            serde_json::from_slice(&data).map_err(|_| WorkBuddyError::InvalidFile)?;
        match value {
            Value::Object(mut object) => {
                let Some(Value::Array(rows)) = object.remove("models") else {
                    return Err(WorkBuddyError::InvalidFile);
                };
                if rows.iter().all(Value::is_object) {
                    Ok(Some(ExistingDocument {
                        rows,
                        shape: FileShape::ObjectWithModels,
                    }))
                } else {
                    Err(WorkBuddyError::InvalidFile)
                }
            }
            Value::Array(rows) if rows.iter().all(Value::is_object) => Ok(Some(ExistingDocument {
                rows,
                shape: FileShape::TopLevelArray,
            })),
            _ => Err(WorkBuddyError::InvalidFile),
        }
    }

    fn validate_readback(&self, expected: &Value) -> Result<(), WorkBuddyError> {
        let data = fs::read(&self.path).map_err(|error| WorkBuddyError::ReadbackMismatch {
            source: Some(error),
        })?;
        let value: Value = serde_json::from_slice(&data)
            .map_err(|_| WorkBuddyError::ReadbackMismatch { source: None })?;
        if value != *expected {
            return Err(WorkBuddyError::ReadbackMismatch { source: None });
        }
        Ok(())
    }

    fn backup_if_needed(&self) -> Result<Option<PathBuf>, WorkBuddyError> {
        if let Some(data) = read_if_exists(&self.path)? {
            let timestamp = Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
            let backup = self.unique_backup_path_at(&timestamp, BACKUP_NAME_ATTEMPTS)?;
            write_atomic(&backup, &data)?;
            trim_backups(&self.path, BACKUP_LIMIT);
            Ok(Some(backup))
        } else {
            Ok(None)
        }
    }

    fn unique_backup_path_at(
        &self,
        timestamp: &str,
        attempts: usize,
    ) -> Result<PathBuf, WorkBuddyError> {
        let file_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("models.json");
        for suffix in 0..attempts {
            let backup_name = if suffix == 0 {
                format!("{file_name}.bak-{timestamp}")
            } else {
                format!("{file_name}.bak-{timestamp}-{suffix}")
            };
            let backup = self.path.with_file_name(backup_name);
            if !backup.exists() {
                return Ok(backup);
            }
        }
        Err(WorkBuddyError::BackupCollision)
    }
}

/// Writes WorkBuddy configuration after a successful proxy start when enabled.
///
/// Callers must run [`require_installed`] before starting the proxy and before
/// invoking this helper. This function intentionally does not probe installation.
pub fn auto_write_after_proxy_start(
    settings: &Settings,
    workbuddy: &WorkBuddyConfig,
    models: &[ModelInfo],
    profile: &ProviderProfile,
    port: u16,
) -> Result<Option<WorkBuddyReport>, WorkBuddyError> {
    if !settings.auto_write_work_buddy_config() {
        return Ok(None);
    }

    workbuddy.write(models, profile, port).map(Some)
}

fn is_managed(row: &Value, profiles: &[ProviderProfile]) -> bool {
    if let Some(provider_id) = row.get("providerId").and_then(Value::as_str) {
        return profiles.iter().any(|profile| profile.id == provider_id);
    }

    let Some(vendor) = row.get("vendor").and_then(Value::as_str) else {
        return false;
    };
    // Rows from before providerId existed are adopted by vendor.
    profiles.iter().any(|profile| profile.vendor == vendor)
}

fn read_if_exists(path: &Path) -> Result<Option<Vec<u8>>, WorkBuddyError> {
    read_if_exists_with_limit(path, MODELS_BYTES_LIMIT)
}

fn read_if_exists_with_limit(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, WorkBuddyError> {
    match fs::metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Err(WorkBuddyError::InvalidFile);
            }
            if metadata.len() > limit {
                return Err(WorkBuddyError::FileTooLarge {
                    size: metadata.len(),
                    limit,
                });
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(WorkBuddyError::Io {
                message: format!("无法读取 {}", path.display()),
                source: error,
            })
        }
    }
    fs::read(path)
        .map(Some)
        .map_err(|error| WorkBuddyError::Io {
            message: format!("无法读取 {}", path.display()),
            source: error,
        })
}

fn make_entry(model: &ModelInfo, profile: &ProviderProfile, port: u16) -> WorkBuddyEntry {
    let name = match profile.kind {
        ProviderKind::Preset => short_display_name(&model.name),
        ProviderKind::Custom => model.name.clone(),
    };

    WorkBuddyEntry {
        api_key: "bridge".to_string(),
        id: model.id.clone(),
        name,
        provider_id: profile.id.clone(),
        supports_images: model.vision,
        supports_tool_call: model.tools,
        url: format!("http://127.0.0.1:{port}/v1/chat/completions"),
        vendor: profile.vendor.clone(),
    }
}

fn short_display_name(name: &str) -> String {
    let suffix = " (Go)";
    let budget = DISPLAY_NAME_LIMIT - suffix.graphemes(true).count();
    if name.graphemes(true).count() <= budget {
        return format!("{name}{suffix}");
    }

    let mut shortened: String = name.graphemes(true).take(budget - 1).collect();
    shortened.push('…');
    shortened.push_str(suffix);
    shortened
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), WorkBuddyError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| WorkBuddyError::Io {
                message: format!("无法创建 {}", parent.display()),
                source: error,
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
        .unwrap_or("models.json");

    for attempt in 0..TEMP_NAME_ATTEMPTS {
        let temp = path.with_file_name(format!("{file_name}.tmp-{unique}-{attempt}"));
        let mut file = match open_protected(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(WorkBuddyError::Io {
                    message: format!("无法创建 {}", temp.display()),
                    source: error,
                })
            }
        };
        if let Err(error) = file.write_all(data) {
            let _ = fs::remove_file(&temp);
            return Err(WorkBuddyError::Io {
                message: format!("无法写入 {}", temp.display()),
                source: error,
            });
        }
        drop(file);

        // WorkBuddy and antivirus software can hold models.json briefly on
        // Windows. Three 50 ms retries avoid turning that transient state into
        // a user-facing failure; the final error remains explicit.
        for rename_attempt in 0..=3 {
            match fs::rename(&temp, path) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let kind = error.kind();
                    if rename_attempt < 3 && kind == io::ErrorKind::PermissionDenied {
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                    let _ = fs::remove_file(&temp);
                    return Err(WorkBuddyError::Io {
                        message: format!("无法替换 {}", path.display()),
                        source: error,
                    });
                }
            }
        }
    }
    Err(WorkBuddyError::TemporaryFileCollision)
}

#[cfg(unix)]
fn open_protected(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_protected(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new().create_new(true).write(true).open(path)
}

fn trim_backups(path: &Path, limit: usize) {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let prefix = format!("{file_name}.bak-");

    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut backups: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(&prefix))
        .collect();
    backups.sort();
    backups.reverse();
    for name in backups.into_iter().skip(limit) {
        let _ = fs::remove_file(directory.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn protected_temp_writes_do_not_clobber_existing_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("models.json.tmp-existing");
        fs::write(&path, "sentinel").unwrap();

        let error = open_protected(&path).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"sentinel");
    }

    #[test]
    fn read_if_exists_rejects_files_over_the_configured_limit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("models.json");
        fs::write(&path, "12345").unwrap();

        let error = read_if_exists_with_limit(&path, 4).unwrap_err();

        assert!(matches!(
            error,
            WorkBuddyError::FileTooLarge { size: 5, limit: 4 }
        ));
    }

    #[test]
    fn readback_mismatch_has_a_distinct_error() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("models.json");
        fs::write(&path, r#"{"models":[]}"#).unwrap();
        let config = WorkBuddyConfig::new(path.clone(), vec![ProviderProfile::opencode_go()]);

        let error = config
            .validate_readback(&json!({"models":[{"id":"expected"}]}))
            .unwrap_err();

        assert!(matches!(error, WorkBuddyError::ReadbackMismatch { .. }));
    }

    #[test]
    fn backup_collision_handling_is_bounded() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("models.json");
        let config = WorkBuddyConfig::new(path.clone(), vec![ProviderProfile::opencode_go()]);

        let collision = directory.path().join("models.json.bak-fixed");
        fs::write(&collision, "occupied").unwrap();
        let backup = config.unique_backup_path_at("fixed", 2).unwrap();
        assert_eq!(backup, directory.path().join("models.json.bak-fixed-1"));

        fs::write(directory.path().join("models.json.bak-fixed-1"), "occupied").unwrap();
        let error = config.unique_backup_path_at("fixed", 2).unwrap_err();
        assert!(matches!(error, WorkBuddyError::BackupCollision));
    }
}
