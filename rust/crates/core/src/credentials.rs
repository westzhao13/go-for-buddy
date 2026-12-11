use std::collections::BTreeMap;

#[cfg(windows)]
use keyring::Error as KeyringError;

use crate::config::ConfigError;

pub const CREDENTIAL_SERVICE: &str = "GoForBuddy";
pub const OPENCODE_GO_ACCOUNT: &str = "opencode-go";

fn trimmed_provider_id(provider_id: &str) -> &str {
    provider_id.trim()
}

fn trimmed_key(key: &str) -> &str {
    key.trim()
}

pub trait CredentialStore {
    fn key(&self, provider_id: &str) -> Result<Option<String>, ConfigError>;
    fn set_key(&mut self, provider_id: &str, key: &str) -> Result<(), ConfigError>;
    fn remove_key(&mut self, provider_id: &str) -> Result<(), ConfigError>;
}

#[derive(Default)]
pub struct MemoryCredentialStore {
    keys: BTreeMap<String, String>,
}

impl CredentialStore for MemoryCredentialStore {
    fn key(&self, provider_id: &str) -> Result<Option<String>, ConfigError> {
        Ok(self.keys.get(trimmed_provider_id(provider_id)).cloned())
    }

    fn set_key(&mut self, provider_id: &str, key: &str) -> Result<(), ConfigError> {
        let provider_id = trimmed_provider_id(provider_id);
        let trimmed = trimmed_key(key);
        if trimmed.is_empty() {
            self.keys.remove(provider_id);
        } else {
            self.keys
                .insert(provider_id.to_string(), trimmed.to_string());
        }
        Ok(())
    }

    fn remove_key(&mut self, provider_id: &str) -> Result<(), ConfigError> {
        self.keys.remove(trimmed_provider_id(provider_id));
        Ok(())
    }
}

/// Windows Credential Manager-backed credential storage.
///
/// Keyring access is blocking. Async callers must run these methods inside
/// `tokio::task::spawn_blocking`.
#[cfg(windows)]
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsCredentialStore;

#[cfg(windows)]
impl WindowsCredentialStore {
    fn entry(provider_id: &str) -> Result<keyring::Entry, ConfigError> {
        let account = trimmed_provider_id(provider_id);
        keyring::Entry::new(CREDENTIAL_SERVICE, account)
            .map_err(|error| keyring_error("open", account, &error))
    }
}

#[cfg(windows)]
impl CredentialStore for WindowsCredentialStore {
    fn key(&self, provider_id: &str) -> Result<Option<String>, ConfigError> {
        let account = trimmed_provider_id(provider_id);
        let entry = Self::entry(account)?;
        match entry.get_password() {
            Ok(key) => Ok(Some(key)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(error) => Err(keyring_error("read", account, &error)),
        }
    }

    fn set_key(&mut self, provider_id: &str, key: &str) -> Result<(), ConfigError> {
        let account = trimmed_provider_id(provider_id);
        let key = trimmed_key(key);
        if key.is_empty() {
            return self.remove_key(account);
        }

        let entry = Self::entry(account)?;
        entry
            .set_password(key)
            .map_err(|error| keyring_error("write", account, &error))
    }

    fn remove_key(&mut self, provider_id: &str) -> Result<(), ConfigError> {
        let account = trimmed_provider_id(provider_id);
        let entry = Self::entry(account)?;
        match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(keyring_error("delete", account, &error)),
        }
    }
}

#[cfg(windows)]
fn keyring_error(action: &str, account: &str, error: &KeyringError) -> ConfigError {
    let reason = match error {
        KeyringError::PlatformFailure(_) => "platform failure",
        KeyringError::NoStorageAccess(_) => "storage access failure",
        KeyringError::NoEntry => "no matching entry",
        KeyringError::BadEncoding(_) => "credential is not valid UTF-8",
        KeyringError::TooLong(_, _) => "credential attribute is too long",
        KeyringError::Invalid(_, _) => "credential attribute is invalid",
        KeyringError::Ambiguous(_) => "multiple credentials matched",
        _ => "unknown credential store error",
    };
    ConfigError::Io(format!(
        "cannot {action} credential for account {account}: {reason}"
    ))
}
