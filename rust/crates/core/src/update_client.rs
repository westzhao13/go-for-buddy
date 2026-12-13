use std::{collections::BTreeMap, error::Error as StdError, io, time::Duration};

use reqwest::{
    header::{ACCEPT, USER_AGENT},
    redirect, StatusCode,
};
use url::Url;

use crate::{
    redact::Redactor,
    update::{
        ensure_allowed_url, evaluate, parse_release, CheckOutcome, Platform, ReleaseInfo,
        UpdateError, Version, DEFAULT_RELEASES_API, RELEASES_API_ENV,
    },
};

pub const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_RELEASE_BYTES: u64 = 512 * 1024;
const MAX_REDIRECT_HOPS: usize = 10;

#[derive(Clone)]
pub struct UpdateClient {
    endpoint: Url,
    current: Version,
    allow_loopback_http: bool,
    http: reqwest::Client,
}

impl UpdateClient {
    pub fn new(current: Version) -> Self {
        let endpoint =
            Url::parse(DEFAULT_RELEASES_API).expect("default releases API must be a valid URL");
        Self::with_endpoint(endpoint, current, false)
    }

    pub fn with_endpoint(endpoint: Url, current: Version, allow_loopback_http: bool) -> Self {
        let policy = redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECT_HOPS {
                return attempt.error(io::Error::other("too many redirects"));
            }
            let downgraded_from_https = attempt
                .previous()
                .iter()
                .any(|prev| prev.scheme() == "https")
                && attempt.url().scheme() != "https";
            if downgraded_from_https {
                let target = attempt.url().to_string();
                return attempt.error(UpdateError::InsecureUrl(target));
            }
            if let Err(err) = ensure_allowed_url(attempt.url().as_str(), allow_loopback_http) {
                return attempt.error(err);
            }
            attempt.follow()
        });

        let is_loopback = endpoint.host_str().is_some_and(|host| {
            matches!(
                host.to_ascii_lowercase().as_str(),
                "127.0.0.1" | "localhost"
            )
        });
        let mut builder = reqwest::Client::builder().redirect(policy);
        if is_loopback {
            builder = builder.no_proxy();
        }
        let http = builder.build().expect("update HTTP client must build");

        Self {
            endpoint,
            current,
            allow_loopback_http,
            http,
        }
    }

    pub fn from_env(env: &BTreeMap<String, String>, current: Version) -> Self {
        if let Some(raw) = env
            .get(RELEASES_API_ENV)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
        {
            if let Ok(url) = Url::parse(raw) {
                return Self::with_endpoint(url, current, true);
            }
        }
        Self::new(current)
    }

    pub async fn fetch_latest(&self) -> Result<ReleaseInfo, UpdateError> {
        ensure_allowed_url(self.endpoint.as_str(), self.allow_loopback_http)?;

        let response = self
            .http
            .get(self.endpoint.clone())
            .timeout(CHECK_TIMEOUT)
            .header(ACCEPT, "application/vnd.github+json")
            .header(USER_AGENT, format!("GoForBuddy/{}", self.current))
            .send()
            .await
            .map_err(|error| map_reqwest_error(&error))?;

        let status = response.status();
        if status == StatusCode::FORBIDDEN || status == StatusCode::TOO_MANY_REQUESTS {
            return Err(UpdateError::RateLimited);
        }
        if status == StatusCode::NOT_FOUND {
            return Err(UpdateError::NoRelease);
        }
        if status != StatusCode::OK {
            return Err(UpdateError::Http(status.as_u16()));
        }

        let data = read_bounded_body(response, MAX_RELEASE_BYTES).await?;
        parse_release(&data)
    }

    pub async fn check(&self, platform: &Platform) -> Result<CheckOutcome, UpdateError> {
        let release = self.fetch_latest().await?;
        evaluate(self.current, release, platform)
    }
}

async fn read_bounded_body(
    mut response: reqwest::Response,
    max_bytes: u64,
) -> Result<Vec<u8>, UpdateError> {
    let content_length = response.content_length();
    if content_length.is_some_and(|length| length > max_bytes) {
        return Err(UpdateError::TooLarge);
    }

    let initial_cap = content_length.unwrap_or(0).min(max_bytes) as usize;
    let mut data = Vec::with_capacity(initial_cap);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| map_reqwest_error(&error))?
    {
        let Some(next_len) = (data.len() as u64).checked_add(chunk.len() as u64) else {
            return Err(UpdateError::TooLarge);
        };
        if next_len > max_bytes {
            return Err(UpdateError::TooLarge);
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

fn map_reqwest_error(error: &reqwest::Error) -> UpdateError {
    let mut source: Option<&(dyn StdError + 'static)> = error.source();
    while let Some(err) = source {
        if let Some(update_err) = err.downcast_ref::<UpdateError>() {
            return update_err.clone();
        }
        source = err.source();
    }
    let redacted = Redactor::new(Vec::<String>::new()).redact(&error.to_string());
    UpdateError::Network(redacted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fetch_rejects_insecure_endpoint_before_sending() {
        let current = Version::parse("0.4.2").unwrap();

        let prod_loopback = UpdateClient::with_endpoint(
            Url::parse("http://127.0.0.1:9999/releases/latest").unwrap(),
            current,
            false,
        );
        assert!(matches!(
            prod_loopback.fetch_latest().await,
            Err(UpdateError::InsecureUrl(_))
        ));

        let mut env_map = BTreeMap::new();
        env_map.insert(
            RELEASES_API_ENV.to_string(),
            "http://example.com/releases/latest".to_string(),
        );
        let override_non_loopback = UpdateClient::from_env(&env_map, current);
        assert!(matches!(
            override_non_loopback.fetch_latest().await,
            Err(UpdateError::InsecureUrl(_))
        ));
    }
}
