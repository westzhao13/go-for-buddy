use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::provider::{ProviderKind, ProviderProfile};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Io(String),
}

#[derive(Debug, Serialize, Deserialize)]
struct ProvidersDocument {
    version: i32,
    providers: Vec<ProviderProfile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ActiveDocument {
    id: String,
}

pub fn parse_providers(data: &[u8]) -> Result<Vec<ProviderProfile>, ConfigError> {
    let document: ProvidersDocument = serde_json::from_slice(data)
        .map_err(|error| ConfigError::Invalid(format!("providers.json is invalid: {error}")))?;
    if document.version != 2 {
        return Err(ConfigError::Invalid(format!(
            "providers.json version {} is not supported; version 2 is required",
            document.version
        )));
    }
    Ok(document.providers)
}

pub fn validate(providers: &[ProviderProfile], port: u16) -> Vec<String> {
    let mut errors = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    let preset = ProviderProfile::opencode_go();

    for profile in providers {
        if !ids.insert(profile.id.clone()) {
            errors.push(format!("duplicate provider id: {}", profile.id));
        }
        if !valid_provider_id(&profile.id) {
            errors.push(format!(
                "provider id must match ^[a-z0-9][a-z0-9-]*$: {}",
                profile.id
            ));
        }
        if profile.name.trim().is_empty() {
            errors.push(format!("provider {} name must not be empty", profile.id));
        }
        if profile.vendor.trim().is_empty() {
            errors.push(format!("provider {} vendor must not be empty", profile.id));
        }
        if profile.client_api_key.trim().is_empty() {
            errors.push(format!(
                "provider {} clientAPIKey must not be empty",
                profile.id
            ));
        }

        if let Ok(url) = url::Url::parse(&profile.upstream_base_url) {
            let scheme_ok = matches!(url.scheme(), "http" | "https");
            let host = url.host_str().unwrap_or_default();
            if !scheme_ok || host.is_empty() {
                errors.push(format!(
                    "provider {} has an invalid base URL: {}",
                    profile.id, profile.upstream_base_url
                ));
            } else {
                let effective_port = url.port().unwrap_or(match url.scheme() {
                    "https" => 443,
                    _ => 80,
                });
                if is_loopback(host) && effective_port == port {
                    errors.push(format!(
                        "provider {} upstream must not point at the proxy itself",
                        profile.id
                    ));
                }
            }
        } else {
            errors.push(format!(
                "provider {} has an invalid base URL: {}",
                profile.id, profile.upstream_base_url
            ));
        }

        if profile.kind == ProviderKind::Preset {
            if profile.id != preset.id {
                errors.push(format!("preset provider id must be {}", preset.id));
            }
            if profile.upstream_base_url != preset.upstream_base_url
                || profile.inject_session_header != preset.inject_session_header
                || profile.user_agent != preset.user_agent
            {
                errors.push(format!(
                    "preset provider upstream, session header, and User-Agent are read-only: {}",
                    profile.id
                ));
            }
        }

        let mut model_ids = std::collections::BTreeSet::new();
        for model in profile.custom_models.as_deref().unwrap_or(&[]) {
            if model.id.trim().is_empty() {
                errors.push(format!(
                    "provider {} contains an empty model id",
                    profile.id
                ));
            } else if !model_ids.insert(model.id.clone()) {
                errors.push(format!(
                    "provider {} contains duplicate model id: {}",
                    profile.id, model.id
                ));
            }
        }
    }

    errors
}

fn valid_provider_id(id: &str) -> bool {
    let mut chars = id.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_loopback(host: &str) -> bool {
    let normalized = host
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    normalized == "127.0.0.1" || normalized == "localhost" || normalized == "::1"
}

pub struct ConfigStore {
    directory: PathBuf,
    port: u16,
}

impl ConfigStore {
    pub fn new(directory: PathBuf, port: u16) -> Self {
        Self { directory, port }
    }

    pub fn providers_path(&self) -> PathBuf {
        self.directory.join("providers.json")
    }

    pub fn active_path(&self) -> PathBuf {
        self.directory.join("active-provider.json")
    }

    pub fn load(&self) -> Result<Vec<ProviderProfile>, ConfigError> {
        fs::create_dir_all(&self.directory)
            .map_err(|error| ConfigError::Io(format!("cannot create config directory: {error}")))?;
        let path = self.providers_path();
        if !path.exists() {
            self.save(&[ProviderProfile::opencode_go()])?;
            return Ok(vec![ProviderProfile::opencode_go()]);
        }

        let data = fs::read(&path)
            .map_err(|error| ConfigError::Io(format!("cannot read {}: {error}", path.display())))?;
        let providers = parse_providers(&data)?;
        let errors = validate(&providers, self.port);
        if !errors.is_empty() {
            return Err(ConfigError::Invalid(errors.join("; ")));
        }
        Ok(providers)
    }

    pub fn save(&self, providers: &[ProviderProfile]) -> Result<(), ConfigError> {
        let errors = validate(providers, self.port);
        if !errors.is_empty() {
            return Err(ConfigError::Invalid(errors.join("; ")));
        }

        fs::create_dir_all(&self.directory)
            .map_err(|error| ConfigError::Io(format!("cannot create config directory: {error}")))?;
        let path = self.providers_path();
        if path.exists() {
            let backup = self.backup_path(&path);
            let _ = fs::copy(&path, &backup);
        }

        let document = ProvidersDocument {
            version: 2,
            providers: providers.to_vec(),
        };
        let value = serde_json::to_value(&document)
            .map_err(|error| ConfigError::Invalid(format!("cannot encode providers: {error}")))?;
        let data = serde_json::to_vec_pretty(&value)
            .map_err(|error| ConfigError::Invalid(format!("cannot encode providers: {error}")))?;
        write_atomic(&path, &data)
    }

    pub fn active_id(&self) -> String {
        read_active_id(&self.active_path()).unwrap_or_else(|| ProviderProfile::opencode_go().id)
    }

    pub fn set_active(&self, id: &str) -> Result<(), ConfigError> {
        let providers = self.load()?;
        if !providers.iter().any(|profile| profile.id == id) {
            return Err(ConfigError::Invalid(format!("provider not found: {id}")));
        }
        let document = ActiveDocument { id: id.to_string() };
        let data = serde_json::to_vec(&document).map_err(|error| {
            ConfigError::Invalid(format!("cannot encode active provider: {error}"))
        })?;
        write_atomic(&self.active_path(), &data)
    }

    pub fn active(&self) -> Result<ProviderProfile, ConfigError> {
        let providers = self.load()?;
        let id = self.active_id();
        providers
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| {
                ConfigError::Invalid(format!(
                    "active-provider.json points to a provider that does not exist: {id}"
                ))
            })
    }

    fn backup_path(&self, path: &Path) -> PathBuf {
        let timestamp = Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
        path.with_file_name(format!(
            "{}.bak-{}",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("providers.json"),
            timestamp
        ))
    }
}

fn read_active_id(path: &Path) -> Option<String> {
    let data = fs::read(path).ok()?;
    let document: ActiveDocument = serde_json::from_slice(&data).ok()?;
    let id = document.id.trim().to_string();
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<(), ConfigError> {
    let temp = path.with_extension(format!(
        "tmp-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0)
    ));
    fs::write(&temp, data)
        .map_err(|error| ConfigError::Io(format!("cannot write {}: {error}", temp.display())))?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        ConfigError::Io(format!("cannot replace {}: {error}", path.display()))
    })
}
