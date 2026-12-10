use std::collections::BTreeMap;

use crate::config::ConfigError;

pub const CREDENTIAL_SERVICE: &str = "GoForBuddy";
pub const OPENCODE_GO_ACCOUNT: &str = "opencode-go";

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
        Ok(self.keys.get(provider_id).cloned())
    }

    fn set_key(&mut self, provider_id: &str, key: &str) -> Result<(), ConfigError> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            self.keys.remove(provider_id);
        } else {
            self.keys
                .insert(provider_id.to_string(), trimmed.to_string());
        }
        Ok(())
    }

    fn remove_key(&mut self, provider_id: &str) -> Result<(), ConfigError> {
        self.keys.remove(provider_id);
        Ok(())
    }
}
