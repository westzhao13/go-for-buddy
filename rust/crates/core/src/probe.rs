//! Asynchronous model availability probes for the local proxy.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use chrono::Utc;
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{sync::Semaphore, task::JoinSet};
use url::Url;

use crate::{
    fs_util::{is_loopback_host, is_retryable_rename_error},
    models::ModelInfo,
    provider::ProviderProfile,
    redact::Redactor,
};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(25);
pub const DEFAULT_CONCURRENCY: usize = 6;
pub const SUCCESS_TTL: i64 = 24 * 60 * 60;
pub const FAILURE_TTL: i64 = 30 * 60;

const MESSAGE_PREFIX_CHARS: usize = 160;
const CACHE_TEMP_ATTEMPTS: usize = 100;
const CACHE_RENAME_RETRIES: usize = 3;
const CACHE_RENAME_RETRY_DELAY: Duration = Duration::from_millis(50);

static CACHE_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub type ProgressCallback = Arc<dyn Fn(usize, usize) + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("invalid probe base URL: {0}")]
    InvalidBaseUrl(#[from] url::ParseError),
    #[error("probe HTTP client could not be built: {0}")]
    ClientBuild(#[from] reqwest::Error),
    #[error("probe cache I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("probe cache JSON failed: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub status: Option<u16>,
    pub available: bool,
    pub tool_calls: Option<usize>,
    pub latency: Option<f64>,
    pub error: Option<String>,
    pub ts: i64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProbeConfig {
    endpoint: Url,
    timeout: Duration,
    concurrency: usize,
}

impl ProbeConfig {
    pub fn for_proxy(port: u16) -> Self {
        Self::from_base_url(format!("http://127.0.0.1:{port}/v1"))
            .expect("loopback proxy URL must be valid")
    }

    pub fn from_base_url(base_url: impl AsRef<str>) -> Result<Self, ProbeError> {
        let trimmed = base_url.as_ref().trim().trim_end_matches('/');
        let base = Url::parse(trimmed)?;
        if base.cannot_be_a_base() {
            return Err(ProbeError::InvalidBaseUrl(
                url::ParseError::RelativeUrlWithoutBase,
            ));
        }

        let mut endpoint = base;
        let path = format!("{}/chat/completions", endpoint.path().trim_end_matches('/'));
        endpoint.set_path(&path);
        endpoint.set_query(None);
        endpoint.set_fragment(None);

        Ok(Self {
            endpoint,
            timeout: DEFAULT_TIMEOUT,
            concurrency: DEFAULT_CONCURRENCY,
        })
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency.max(1);
        self
    }

    pub fn endpoint(&self) -> Url {
        self.endpoint.clone()
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn concurrency(&self) -> usize {
        self.concurrency
    }
}

#[derive(Clone, Debug)]
pub struct ProbeClient {
    config: ProbeConfig,
    http: reqwest::Client,
    redactor: Arc<Redactor>,
}

impl ProbeClient {
    pub fn for_proxy(port: u16, redactor: Redactor) -> Result<Self, ProbeError> {
        Self::from_config(ProbeConfig::for_proxy(port), redactor)
    }

    pub fn with_base_url(
        base_url: impl AsRef<str>,
        redactor: Redactor,
    ) -> Result<Self, ProbeError> {
        Self::from_config(ProbeConfig::from_base_url(base_url)?, redactor)
    }

    pub fn from_config(config: ProbeConfig, redactor: Redactor) -> Result<Self, ProbeError> {
        let mut builder = reqwest::Client::builder();
        if is_loopback_url(&config.endpoint) {
            builder = builder.no_proxy();
        }
        Ok(Self {
            config,
            http: builder.build()?,
            redactor: Arc::new(redactor),
        })
    }

    pub fn config(&self) -> &ProbeConfig {
        &self.config
    }

    pub async fn probe(&self, model: &ModelInfo, profile: &ProviderProfile) -> ProbeResult {
        let started = Instant::now();
        let body = json!({
            "model": model.id,
            "messages": [{"role": "user", "content": "ping"}],
            "max_tokens": 16,
            "tools": [{
                "type": "function",
                "function": {
                    "name": "noop",
                    "description": "noop",
                    "parameters": {"type": "object", "properties": {}}
                }
            }],
            "tool_choice": "auto"
        });

        let response = self
            .http
            .post(self.config.endpoint())
            .timeout(self.config.timeout)
            .header(CONTENT_TYPE, "application/json")
            .json(&body)
            .send()
            .await;

        let (status, message, tool_calls) = match response {
            Ok(response) => {
                let status = response.status().as_u16();
                match response.text().await {
                    Ok(text) if status == 200 => (Some(status), None, Some(tool_call_count(&text))),
                    Ok(text) => (Some(status), error_message(&text), None),
                    Err(error) => (
                        None,
                        Some(format!("failed to read probe response body: {error}")),
                        None,
                    ),
                }
            }
            Err(error) => (None, Some(error.to_string()), None),
        };

        let available = status == Some(200);
        let error = message
            .as_deref()
            .map(|message| self.redactor.redact(message));
        let reason = translate_reason(status, message.as_deref(), model, profile, &self.redactor);
        let latency = round_latency(started.elapsed());

        ProbeResult {
            status,
            available,
            tool_calls: available.then_some(tool_calls.unwrap_or(0)),
            latency: Some(latency),
            error: if available { None } else { error },
            ts: Utc::now().timestamp(),
            reason,
        }
    }

    pub async fn probe_all(
        &self,
        models: &[ModelInfo],
        profile: &ProviderProfile,
        progress: Option<ProgressCallback>,
    ) -> BTreeMap<String, ProbeResult> {
        let mut selected = models
            .iter()
            .filter(|model| model.is_chat())
            .collect::<Vec<_>>();
        selected.sort_by(|left, right| left.id.cmp(&right.id));
        let total = selected.len();
        let permits = Arc::new(Semaphore::new(self.config.concurrency));
        let mut tasks = JoinSet::new();

        for model in selected {
            let client = self.clone();
            let profile = profile.clone();
            let permits = Arc::clone(&permits);
            let model = model.clone();
            let model_id = model.id.clone();
            tasks.spawn(async move {
                let _permit = permits
                    .acquire_owned()
                    .await
                    .expect("probe semaphore must remain open");
                let result = client.probe(&model, &profile).await;
                (model_id, result)
            });
        }

        let mut results = BTreeMap::new();
        let mut completed = 0;
        while let Some(joined) = tasks.join_next().await {
            if let Ok((model_id, result)) = joined {
                results.insert(model_id, result);
                completed += 1;
                if let Some(progress) = progress.as_ref() {
                    progress(completed, total);
                }
            }
        }
        results
    }
}

pub fn translate_reason(
    status: Option<u16>,
    message: Option<&str>,
    model: &ModelInfo,
    profile: &ProviderProfile,
    redactor: &Redactor,
) -> Option<String> {
    if status == Some(200) {
        return None;
    }

    let text = redactor.redact(message.unwrap_or(""));
    if text.contains("RegionError") || (status == Some(403) && model.limited_regions) {
        return Some("地区限制：Console › Settings › Privacy › Regions 打开 Global".to_string());
    }
    if status == Some(400) && text.to_lowercase().contains("train") {
        return Some(
            "需授权训练数据端点：Console › Settings › Privacy 打开「Allow paid endpoints that train on request data」"
                .to_string(),
        );
    }
    if matches!(status, Some(401 | 403)) {
        return Some(format!(
            "鉴权失败：检查「{}」的 API Key 是否有效/有该模型权限",
            profile.name
        ));
    }
    if status == Some(404) {
        return Some("模型不存在或未对该账号开放".to_string());
    }
    if let Some(status) = status {
        return Some(format!("HTTP {status}：{}", prefix_chars(&text)));
    }
    if text.is_empty() {
        Some("请求失败（无错误信息）".to_string())
    } else {
        Some(prefix_chars(&text))
    }
}

#[derive(Debug)]
pub struct ProbeCache {
    path: PathBuf,
    entries: BTreeMap<String, ProbeResult>,
    redactor: Redactor,
}

impl ProbeCache {
    pub fn load(path: impl Into<PathBuf>, redactor: Redactor) -> Self {
        let path = path.into();
        let (mut entries, malformed) = fs::read(&path)
            .ok()
            .map(
                |data| match serde_json::from_slice::<BTreeMap<String, ProbeResult>>(&data) {
                    Ok(entries) => (entries, false),
                    Err(_) => (BTreeMap::new(), true),
                },
            )
            .unwrap_or_default();
        let mut needs_save = malformed;
        for result in entries.values_mut() {
            let sanitized = sanitize_result(result, &redactor);
            if *result != sanitized {
                *result = sanitized;
                needs_save = true;
            }
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            if let Ok(metadata) = fs::metadata(&path) {
                needs_save |= metadata.permissions().mode() & 0o777 != 0o600;
            }
        }

        let cache = Self {
            path,
            entries,
            redactor,
        };
        if needs_save {
            let _ = cache.save();
        }
        cache
    }

    pub fn key_for(profile: &ProviderProfile, model_id: &str) -> String {
        format!("{}|{}|{}", profile.id, profile.upstream_base_url, model_id)
    }

    pub fn entries(&self) -> &BTreeMap<String, ProbeResult> {
        &self.entries
    }

    pub fn store(&mut self, profile: &ProviderProfile, model_id: &str, result: ProbeResult) {
        self.entries.insert(
            Self::key_for(profile, model_id),
            sanitize_result(&result, &self.redactor),
        );
    }

    pub fn reusable(
        &self,
        profile: &ProviderProfile,
        model_id: &str,
        now: i64,
    ) -> Option<ProbeResult> {
        let result = self.entries.get(&Self::key_for(profile, model_id))?;
        let age = now.checked_sub(result.ts)?;
        if age < 0 {
            return None;
        }
        let ttl = if result.available {
            SUCCESS_TTL
        } else {
            FAILURE_TTL
        };
        (age < ttl).then(|| result.clone())
    }

    pub fn save(&self) -> Result<(), ProbeError> {
        let data = serde_json::to_vec_pretty(&self.entries)?;
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }

        let mut temp = TemporaryCacheFile::create(&self.path)?;
        temp.write_all(&data)?;
        temp.sync_all()?;
        temp.commit(&self.path)?;
        Ok(())
    }
}

struct TemporaryCacheFile {
    path: Option<PathBuf>,
    file: Option<fs::File>,
}

impl TemporaryCacheFile {
    fn create(target: &Path) -> io::Result<Self> {
        let parent = target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("probe-cache");

        for _ in 0..CACHE_TEMP_ATTEMPTS {
            let suffix = CACHE_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let temp_path = parent.join(format!(".{file_name}.{}.{suffix}.tmp", process::id()));
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }

            match options.open(&temp_path) {
                Ok(file) => {
                    return Ok(Self {
                        path: Some(temp_path),
                        file: Some(file),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }

        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a unique probe cache temporary file",
        ))
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.open_file()?.write_all(data)
    }

    fn sync_all(&mut self) -> io::Result<()> {
        self.open_file()?.sync_all()
    }

    fn commit(mut self, target: &Path) -> io::Result<()> {
        drop(self.file.take());
        let path = self.path.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "probe cache temporary file path is missing",
            )
        })?;

        for rename_attempt in 0..=CACHE_RENAME_RETRIES {
            match fs::rename(&path, target) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    if rename_attempt < CACHE_RENAME_RETRIES && is_retryable_rename_error(&error) {
                        thread::sleep(CACHE_RENAME_RETRY_DELAY);
                        continue;
                    }
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
            }
        }
        unreachable!("rename retry loop always returns")
    }

    fn open_file(&mut self) -> io::Result<&mut fs::File> {
        self.file.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "probe cache temporary file handle is missing",
            )
        })
    }
}

impl Drop for TemporaryCacheFile {
    fn drop(&mut self) {
        drop(self.file.take());
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn tool_call_count(text: &str) -> usize {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| {
            value
                .get("choices")?
                .as_array()?
                .first()?
                .get("message")?
                .get("tool_calls")?
                .as_array()
                .map(Vec::len)
        })
        .unwrap_or(0)
}

fn error_message(text: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(text).ok();
    let message = parsed
        .as_ref()
        .and_then(|value| value.get("error"))
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.get("type").and_then(Value::as_str))
        })
        .map(str::to_string)
        .or_else(|| (!text.is_empty()).then(|| text.to_string()));
    message
}

fn round_latency(elapsed: Duration) -> f64 {
    (elapsed.as_secs_f64() * 100.0).round() / 100.0
}

fn prefix_chars(text: &str) -> String {
    text.chars().take(MESSAGE_PREFIX_CHARS).collect()
}

fn sanitize_result(result: &ProbeResult, redactor: &Redactor) -> ProbeResult {
    let mut clean = result.clone();
    clean.error = result.error.as_deref().map(|text| redactor.redact(text));
    clean.reason = result.reason.as_deref().map(|text| redactor.redact(text));
    clean
}

fn is_loopback_url(url: &Url) -> bool {
    url.host_str().is_some_and(is_loopback_host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_loopback_probe_endpoints() {
        assert!(is_loopback_url(
            &Url::parse("http://127.0.0.1:8787/v1/chat/completions").unwrap()
        ));
        assert!(is_loopback_url(
            &Url::parse("http://localhost:8787/v1/chat/completions").unwrap()
        ));
        assert!(is_loopback_url(
            &Url::parse("http://[::1]:8787/v1/chat/completions").unwrap()
        ));
        assert!(!is_loopback_url(
            &Url::parse("https://opencode.ai/inference/go/openai/v1/chat/completions").unwrap()
        ));
    }
}
