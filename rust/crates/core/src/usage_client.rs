use std::time::Duration;

use chrono::Utc;
use reqwest::{
    header::{ACCEPT, AUTHORIZATION, USER_AGENT},
    StatusCode,
};
use url::form_urlencoded::byte_serialize;
use url::Url;

use crate::{
    provider::ProviderProfile,
    redact::Redactor,
    usage::{parse_usage, UsageSnapshot},
};

pub const DEFAULT_ENDPOINT: &str = "https://opencode.ai/zen/go/v1/usage";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UsageError {
    #[error("未配置 OpenCode Go API Key")]
    MissingKey,
    #[error("用量接口响应异常")]
    BadResponse,
    #[error("{}", http_message(.0))]
    Http(u16),
    #[error("用量接口返回格式无法识别")]
    Decode,
    #[error("用量接口请求失败：{0}")]
    Network(String),
}

fn http_message(status: &u16) -> String {
    match status {
        401 | 403 => "用量接口鉴权失败：请检查 API Key".to_string(),
        status => format!("用量接口 HTTP {status}"),
    }
}

#[derive(Clone)]
pub struct UsageClient {
    endpoint: Url,
    timeout: Duration,
    http: reqwest::Client,
}

impl Default for UsageClient {
    fn default() -> Self {
        Self::new()
    }
}

impl UsageClient {
    pub fn new() -> Self {
        let endpoint =
            Url::parse(DEFAULT_ENDPOINT).expect("default usage endpoint must be a valid URL");
        Self::with_endpoint(endpoint, DEFAULT_TIMEOUT)
    }

    pub fn with_endpoint(endpoint: Url, timeout: Duration) -> Self {
        Self {
            endpoint,
            timeout,
            http: reqwest::Client::new(),
        }
    }

    pub async fn fetch(&self, api_key: &str) -> Result<UsageSnapshot, UsageError> {
        let key = api_key.trim();
        if key.is_empty() {
            return Err(UsageError::MissingKey);
        }

        let response = self
            .http
            .get(self.endpoint.clone())
            .timeout(self.timeout)
            .header(AUTHORIZATION, format!("Bearer {key}"))
            .header(ACCEPT, "application/json")
            .header(
                USER_AGENT,
                ProviderProfile::opencode_go().user_agent.as_str(),
            )
            .send()
            .await
            .map_err(|error| network_error(&error, key))?;

        let status = response.status();
        if status != StatusCode::OK {
            return Err(UsageError::Http(status.as_u16()));
        }

        let data = response
            .bytes()
            .await
            .map_err(|error| network_error(&error, key))?;
        parse_usage(&data, Utc::now()).ok_or(UsageError::Decode)
    }
}

fn network_error(error: &reqwest::Error, key: &str) -> UsageError {
    let mut message = Redactor::new([key]).redact(&error.to_string());
    message = message.replace(key, "<redacted>");
    let encoded: String = byte_serialize(key.as_bytes()).collect();
    if encoded != key {
        message = message.replace(&encoded, "<redacted>");
    }
    UsageError::Network(message)
}
