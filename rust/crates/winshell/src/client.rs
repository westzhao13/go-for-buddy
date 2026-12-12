#![cfg_attr(not(windows), allow(dead_code))]

//! Stateless local-proxy HTTP client, cached model probing workflow, and
//! blocking credential-manager wrappers shared by both CLI and GUI worker.

use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use chrono::Utc;
use goforbuddy_core::{
    config::ConfigStore,
    models::{parse_models, ModelInfo},
    paths::ResolvedPaths,
    probe::{ProbeCache, ProbeClient, ProbeResult},
    provider::ProviderProfile,
    redact::Redactor,
};

const LOOPBACK_HTTP_TIMEOUT: Duration = Duration::from_secs(15);

pub struct ProbeOutcome {
    pub providers: Vec<ProviderProfile>,
    pub profile: ProviderProfile,
    pub available: Vec<ModelInfo>,
    pub total_chat: usize,
    pub results: BTreeMap<String, ProbeResult>,
}

pub fn loopback_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(LOOPBACK_HTTP_TIMEOUT)
        .build()
        .expect("loopback reqwest client must build")
}

pub async fn check_local_health(client: &reqwest::Client, port: u16) -> Result<String, String> {
    let url = format!("http://127.0.0.1:{port}/health");
    let response = client
        .get(&url)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .map_err(|error| format!("无响应：{error}"))?;
    let status = response.status();
    if status.is_success() {
        Ok(format!("HTTP {}", status.as_u16()))
    } else {
        Err(format!("HTTP {}", status.as_u16()))
    }
}

pub async fn fetch_models_via_proxy(
    client: &reqwest::Client,
    port: u16,
) -> Result<Vec<ModelInfo>, String> {
    let url = format!("http://127.0.0.1:{port}/v1/models");
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|error| format!("请求本地代理失败：{error}"))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("读取模型列表失败：{error}"))?;
    if !status.is_success() {
        return Err(format!("模型列表接口返回 HTTP {}", status.as_u16()));
    }
    Ok(parse_models(&bytes))
}

pub async fn probe_active_provider(
    client: &reqwest::Client,
    paths: &ResolvedPaths,
    port: u16,
    force_refresh: bool,
) -> Result<ProbeOutcome, String> {
    let store = ConfigStore::new(paths.config_dir.clone(), port);
    let providers = store.load().map_err(|error| error.to_string())?;
    let profile = store.active().map_err(|error| error.to_string())?;
    let api_key = read_credential(profile.id.clone())
        .await?
        .unwrap_or_default();
    let redactor = Redactor::new(if api_key.trim().is_empty() {
        Vec::new()
    } else {
        vec![api_key]
    });

    let models = fetch_models_via_proxy(client, port).await?;
    let chat_models: Vec<ModelInfo> = models.iter().filter(|m| m.is_chat()).cloned().collect();
    let total_chat = chat_models.len();
    let cache_path = paths.config_dir.join("probe-cache.json");
    let (available, results) = probe_models_with_cache(
        &chat_models,
        &profile,
        port,
        cache_path,
        redactor,
        force_refresh,
    )
    .await?;

    Ok(ProbeOutcome {
        providers,
        profile,
        available,
        total_chat,
        results,
    })
}

async fn probe_models_with_cache(
    chat_models: &[ModelInfo],
    profile: &ProviderProfile,
    port: u16,
    cache_path: PathBuf,
    redactor: Redactor,
    force_refresh: bool,
) -> Result<(Vec<ModelInfo>, BTreeMap<String, ProbeResult>), String> {
    if chat_models.is_empty() {
        return Ok((Vec::new(), BTreeMap::new()));
    }

    let mut cache = ProbeCache::load(cache_path, redactor.clone());
    let now = Utc::now().timestamp();
    let mut results = BTreeMap::new();
    let mut to_probe = Vec::new();

    for model in chat_models {
        if !force_refresh {
            if let Some(reused) = cache.reusable(profile, &model.id, now) {
                results.insert(model.id.clone(), reused);
                continue;
            }
        }
        to_probe.push(model.clone());
    }

    if !to_probe.is_empty() {
        let probe_client =
            ProbeClient::for_proxy(port, redactor).map_err(|error| error.to_string())?;
        let fresh = probe_client.probe_all(&to_probe, profile, None).await;
        for (model_id, result) in fresh {
            cache.store(profile, &model_id, result.clone());
            results.insert(model_id, result);
        }
        let _ = cache.save();
    }

    let available = chat_models
        .iter()
        .filter(|m| results.get(&m.id).is_some_and(|r| r.available))
        .cloned()
        .collect();
    Ok((available, results))
}

pub async fn read_credential(provider_id: String) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || read_credential_blocking(&provider_id))
        .await
        .map_err(|error| format!("凭据读取任务失败：{error}"))?
}

pub async fn write_credential(provider_id: String, key: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || write_credential_blocking(&provider_id, &key))
        .await
        .map_err(|error| format!("凭据写入任务失败：{error}"))?
}

#[cfg(windows)]
fn read_credential_blocking(provider_id: &str) -> Result<Option<String>, String> {
    use goforbuddy_core::credentials::{CredentialStore, WindowsCredentialStore};
    WindowsCredentialStore
        .key(provider_id)
        .map_err(|error| error.to_string())
}

#[cfg(windows)]
fn write_credential_blocking(provider_id: &str, key: &str) -> Result<(), String> {
    use goforbuddy_core::credentials::{CredentialStore, WindowsCredentialStore};
    let mut store = WindowsCredentialStore;
    if key.trim().is_empty() {
        store
            .remove_key(provider_id)
            .map_err(|error| error.to_string())
    } else {
        store
            .set_key(provider_id, key)
            .map_err(|error| error.to_string())
    }
}

#[cfg(not(windows))]
fn read_credential_blocking(_provider_id: &str) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(windows))]
fn write_credential_blocking(_provider_id: &str, _key: &str) -> Result<(), String> {
    Ok(())
}
