//! WorkBuddy models.json adapter.
//!
//! WorkBuddy may normalize models.json to either `{"models": [...]}` or a
//! top-level array. Writes preserve whichever shape is already present; a new
//! file uses the object shape.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chrono::Utc;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    models::ModelInfo,
    provider::{ProviderKind, ProviderProfile},
};

const DISPLAY_NAME_LIMIT: usize = 24;
const BACKUP_LIMIT: usize = 5;

#[derive(Debug, thiserror::Error)]
pub enum WorkBuddyError {
    #[error("本次没有可用模型，未改动 models.json")]
    NoAvailableModels,
    #[error("WorkBuddy 配置文件结构无效")]
    InvalidFile,
    #[error("WorkBuddy 配置文件不存在")]
    MissingConfig,
    #[error("当前配置里没有 Go for Buddy 写入的模型条目")]
    NothingManaged,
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
    id: String,
    name: String,
    vendor: String,
    provider_id: String,
    api_key: String,
    url: String,
    supports_tool_call: bool,
    supports_images: bool,
}

#[derive(Debug)]
pub struct WorkBuddyConfig {
    path: PathBuf,
    managed_providers: Vec<ProviderProfile>,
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
    pub fn write(
        &self,
        models: &[ModelInfo],
        profile: &ProviderProfile,
        port: u16,
    ) -> Result<WorkBuddyReport, WorkBuddyError> {
        if models.is_empty() {
            return Err(WorkBuddyError::NoAvailableModels);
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
        self.validate_readback()?;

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
        self.validate_readback()?;

        Ok(removed)
    }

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

    fn validate_readback(&self) -> Result<(), WorkBuddyError> {
        let data = fs::read(&self.path).map_err(|_| WorkBuddyError::InvalidFile)?;
        let value: Value =
            serde_json::from_slice(&data).map_err(|_| WorkBuddyError::InvalidFile)?;
        match value {
            Value::Object(object) => object
                .get("models")
                .and_then(Value::as_array)
                .is_some_and(|rows| rows.iter().all(Value::is_object))
                .then_some(())
                .ok_or(WorkBuddyError::InvalidFile),
            Value::Array(rows) if rows.iter().all(Value::is_object) => Ok(()),
            _ => Err(WorkBuddyError::InvalidFile),
        }
    }

    fn backup_if_needed(&self) -> Result<Option<PathBuf>, WorkBuddyError> {
        if let Some(data) = read_if_exists(&self.path)? {
            let backup = self.unique_backup_path();
            write_atomic(&backup, &data)?;
            trim_backups(&self.path, BACKUP_LIMIT);
            Ok(Some(backup))
        } else {
            Ok(None)
        }
    }

    fn unique_backup_path(&self) -> PathBuf {
        let timestamp = Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
        let file_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("models.json");
        let mut backup = self
            .path
            .with_file_name(format!("{file_name}.bak-{timestamp}"));
        for suffix in 1.. {
            if !backup.exists() {
                return backup;
            }
            backup = self
                .path
                .with_file_name(format!("{file_name}.bak-{timestamp}-{suffix}"));
        }
        unreachable!("the loop either returns or advances the suffix forever")
    }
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
    match fs::metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(WorkBuddyError::InvalidFile),
    }
    fs::read(path)
        .map(Some)
        .map_err(|_| WorkBuddyError::InvalidFile)
}

fn make_entry(model: &ModelInfo, profile: &ProviderProfile, port: u16) -> WorkBuddyEntry {
    let name = match profile.kind {
        ProviderKind::Preset => short_display_name(&model.name),
        ProviderKind::Custom => model.name.clone(),
    };

    WorkBuddyEntry {
        id: model.id.clone(),
        name,
        vendor: profile.vendor.clone(),
        provider_id: profile.id.clone(),
        api_key: "bridge".to_string(),
        url: format!("http://127.0.0.1:{port}/v1/chat/completions"),
        supports_tool_call: model.tools,
        supports_images: model.vision,
    }
}

fn short_display_name(name: &str) -> String {
    let suffix = " (Go)";
    let budget = DISPLAY_NAME_LIMIT - suffix.chars().count();
    if name.chars().count() <= budget {
        return format!("{name}{suffix}");
    }

    // Rust counts Unicode scalar values, while Swift counts extended grapheme
    // clusters. Emoji-heavy names may therefore differ by one or two visible
    // characters; this is acceptable for the MVP.
    let mut shortened: String = name.chars().take(budget - 1).collect();
    shortened.push('…');
    shortened.push_str(suffix);
    shortened
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), WorkBuddyError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|_| WorkBuddyError::InvalidFile)?;
        }
    }

    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or_default();
    let temp = path.with_extension(format!("tmp-{unique}"));
    write_protected(&temp, data).map_err(|_| WorkBuddyError::InvalidFile)?;

    // WorkBuddy and antivirus software can hold models.json briefly on
    // Windows. Three 50 ms retries avoid turning that transient state into a
    // user-facing failure; the final error remains explicit.
    for attempt in 0..=3 {
        match fs::rename(&temp, path) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let kind = error.kind();
                if attempt == 3 || kind != std::io::ErrorKind::PermissionDenied {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    let _ = fs::remove_file(&temp);
    Err(WorkBuddyError::InvalidFile)
}

#[cfg(unix)]
fn write_protected(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(data)
}

#[cfg(not(unix))]
fn write_protected(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    file.write_all(data)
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
