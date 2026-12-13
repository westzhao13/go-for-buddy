use std::{
    collections::BTreeMap,
    error::Error as StdError,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use reqwest::{
    header::{ACCEPT, USER_AGENT},
    redirect, StatusCode,
};
use url::Url;

use crate::update::{
    ensure_allowed_url, evaluate, parse_checksums, parse_expanded_assets, parse_release,
    parse_web_tag, redact_untrusted, sha256_file_hex, CheckOutcome, Platform, ReleaseInfo,
    UpdateError, UpdatePlan, Version, DEFAULT_RELEASES_API, DEFAULT_WEB_LATEST_URL,
    RELEASES_API_ENV,
};

pub const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
pub const MAX_RELEASE_BYTES: u64 = 512 * 1024;
pub const MAX_CHECKSUMS_BYTES: u64 = 64 * 1024;
pub const MAX_PACKAGE_BYTES: u64 = 100 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 10;

#[derive(Clone)]
pub struct UpdateClient {
    endpoint: Result<Url, String>,
    web_fallback_latest_url: Option<Url>,
    current: Version,
    allow_loopback_http: bool,
    http: reqwest::Client,
}

impl UpdateClient {
    pub fn new(current: Version) -> Self {
        let endpoint =
            Url::parse(DEFAULT_RELEASES_API).expect("default releases API must be a valid URL");
        let web_fallback =
            Url::parse(DEFAULT_WEB_LATEST_URL).expect("default web releases URL must be valid");
        Self::with_endpoint(endpoint, current, false).with_web_fallback(web_fallback)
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
                let target = redact_untrusted(attempt.url().as_str());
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
            endpoint: Ok(endpoint),
            web_fallback_latest_url: None,
            current,
            allow_loopback_http,
            http,
        }
    }

    pub fn with_web_fallback(mut self, url: Url) -> Self {
        self.web_fallback_latest_url = Some(url);
        self
    }

    pub fn from_env(env: &BTreeMap<String, String>, current: Version) -> Self {
        if let Some(raw) = env
            .get(RELEASES_API_ENV)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
        {
            return match Url::parse(raw) {
                Ok(url) => Self::with_endpoint(url, current, true),
                Err(_) => Self {
                    endpoint: Err(redact_untrusted(raw)),
                    web_fallback_latest_url: None,
                    current,
                    allow_loopback_http: true,
                    http: reqwest::Client::new(),
                },
            };
        }
        Self::new(current)
    }

    pub async fn fetch_latest(&self) -> Result<ReleaseInfo, UpdateError> {
        let endpoint = self
            .endpoint
            .as_ref()
            .map_err(|raw| UpdateError::InsecureUrl(raw.clone()))?;
        ensure_allowed_url(endpoint.as_str(), self.allow_loopback_http)?;

        let response = self
            .http
            .get(endpoint.clone())
            .timeout(CHECK_TIMEOUT)
            .header(ACCEPT, "application/vnd.github+json")
            .header(USER_AGENT, format!("GoForBuddy/{}", self.current))
            .send()
            .await
            .map_err(|error| map_reqwest_error(&error))?;

        match check_status(response.status()) {
            Ok(()) => {
                let data = read_bounded_body(response, MAX_RELEASE_BYTES).await?;
                parse_release(&data)
            }
            Err(UpdateError::RateLimited) => {
                if let Some(web_url) = &self.web_fallback_latest_url {
                    self.fetch_latest_from_web(web_url).await
                } else {
                    Err(UpdateError::RateLimited)
                }
            }
            Err(err) => Err(err),
        }
    }

    async fn fetch_latest_from_web(&self, latest_url: &Url) -> Result<ReleaseInfo, UpdateError> {
        ensure_allowed_url(latest_url.as_str(), self.allow_loopback_http)?;
        let user_agent = format!("GoForBuddy/{}", self.current);

        let response = self
            .http
            .get(latest_url.clone())
            .timeout(CHECK_TIMEOUT)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, &user_agent)
            .send()
            .await
            .map_err(|error| map_reqwest_error(&error))?;
        check_status(response.status())?;

        let final_url = response.url().as_str().to_string();
        let data = read_bounded_body(response, MAX_RELEASE_BYTES).await?;
        let (tag, version) = parse_web_tag(&data, Some(&final_url)).ok_or(UpdateError::Decode)?;

        let expanded_url = latest_url
            .join(&format!("expanded_assets/{tag}"))
            .map_err(|_| UpdateError::Decode)?;
        let html_url = latest_url
            .join(&format!("tag/{tag}"))
            .map_err(|_| UpdateError::Decode)?;
        ensure_allowed_url(expanded_url.as_str(), self.allow_loopback_http)?;

        let assets_response = self
            .http
            .get(expanded_url.clone())
            .timeout(CHECK_TIMEOUT)
            .header(USER_AGENT, &user_agent)
            .send()
            .await
            .map_err(|error| map_reqwest_error(&error))?;
        check_status(assets_response.status())?;

        let assets_bytes = read_bounded_body(assets_response, MAX_RELEASE_BYTES).await?;
        let html = String::from_utf8(assets_bytes).map_err(|_| UpdateError::Decode)?;
        let assets = parse_expanded_assets(&html, &tag, &expanded_url);

        Ok(ReleaseInfo {
            tag,
            version,
            notes: String::new(),
            html_url: html_url.into(),
            assets,
        })
    }

    pub async fn check(&self, platform: &Platform) -> Result<CheckOutcome, UpdateError> {
        let release = self.fetch_latest().await?;
        evaluate(self.current, release, platform)
    }

    pub async fn download_verified(
        &self,
        plan: &UpdatePlan,
        dir: &Path,
        on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, UpdateError> {
        self.download_verified_with_limit(plan, dir, MAX_PACKAGE_BYTES, on_progress)
            .await
    }

    pub async fn download_verified_with_limit(
        &self,
        plan: &UpdatePlan,
        dir: &Path,
        max_package_bytes: u64,
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, UpdateError> {
        if let Err(raw) = &self.endpoint {
            return Err(UpdateError::InsecureUrl(raw.clone()));
        }
        ensure_allowed_url(&plan.checksums.download_url, self.allow_loopback_http)?;
        ensure_allowed_url(&plan.asset.download_url, self.allow_loopback_http)?;

        let user_agent = format!("GoForBuddy/{}", self.current);

        let checksums_response = self
            .http
            .get(&plan.checksums.download_url)
            .timeout(DOWNLOAD_TIMEOUT)
            .header(USER_AGENT, &user_agent)
            .send()
            .await
            .map_err(|error| map_reqwest_error(&error))?;
        check_status(checksums_response.status())?;

        let checksums_bytes = read_bounded_body(checksums_response, MAX_CHECKSUMS_BYTES).await?;
        let checksums_text = String::from_utf8(checksums_bytes).map_err(|_| UpdateError::Decode)?;
        let expected_hash = parse_checksums(&checksums_text)
            .get(&plan.asset.name)
            .cloned()
            .ok_or(UpdateError::ChecksumMismatch)?;

        let mut response = self
            .http
            .get(&plan.asset.download_url)
            .timeout(DOWNLOAD_TIMEOUT)
            .header(USER_AGENT, &user_agent)
            .send()
            .await
            .map_err(|error| map_reqwest_error(&error))?;
        check_status(response.status())?;

        let total = response.content_length();
        if total.is_some_and(|length| length > max_package_bytes) {
            return Err(UpdateError::TooLarge);
        }

        fs::create_dir_all(dir)
            .map_err(|error| UpdateError::Io(redact_untrusted(&error.to_string())))?;
        let part_path = dir.join(format!("{}.part", plan.asset.name));
        let final_path = dir.join(&plan.asset.name);

        let mut cleanup = PartCleanup::new(part_path.clone());
        let downloaded = {
            let mut file = File::create(&part_path)
                .map_err(|error| UpdateError::Io(redact_untrusted(&error.to_string())))?;
            let mut downloaded: u64 = 0;
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|error| map_reqwest_error(&error))?
            {
                let Some(next_total) = downloaded.checked_add(chunk.len() as u64) else {
                    return Err(UpdateError::TooLarge);
                };
                if next_total > max_package_bytes {
                    return Err(UpdateError::TooLarge);
                }
                file.write_all(&chunk)
                    .map_err(|error| UpdateError::Io(redact_untrusted(&error.to_string())))?;
                downloaded = next_total;
                on_progress(downloaded, total);
            }
            file.flush()
                .map_err(|error| UpdateError::Io(redact_untrusted(&error.to_string())))?;
            downloaded
        };

        if let Some(expected_len) = total {
            if downloaded != expected_len {
                return Err(UpdateError::Network(format!(
                    "下载中断：已接收 {downloaded}/{expected_len} 字节"
                )));
            }
        }

        let actual_hash = sha256_file_hex(&part_path)?;
        if actual_hash != expected_hash {
            return Err(UpdateError::ChecksumMismatch);
        }

        if final_path.exists() {
            let _ = fs::remove_file(&final_path);
        }
        fs::rename(&part_path, &final_path)
            .map_err(|error| UpdateError::Io(redact_untrusted(&error.to_string())))?;
        cleanup.disarm();
        Ok(final_path)
    }
}

struct PartCleanup(Option<PathBuf>);

impl PartCleanup {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for PartCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn check_status(status: StatusCode) -> Result<(), UpdateError> {
    if status == StatusCode::FORBIDDEN || status == StatusCode::TOO_MANY_REQUESTS {
        return Err(UpdateError::RateLimited);
    }
    if status == StatusCode::NOT_FOUND {
        return Err(UpdateError::NoRelease);
    }
    if status != StatusCode::OK {
        return Err(UpdateError::Http(status.as_u16()));
    }
    Ok(())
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
    let redacted = redact_untrusted(&error.to_string());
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

    #[tokio::test]
    async fn download_verified_rejects_insecure_plan_urls_before_network() {
        use crate::update::{ReleaseAsset, CHECKSUMS_ASSET};

        let current = Version::parse("0.4.2").unwrap();
        let client = UpdateClient::new(current);
        let dir = tempfile::tempdir().unwrap();

        let bad_asset = UpdatePlan {
            release: ReleaseInfo {
                tag: "v0.5.0".to_string(),
                version: Version::parse("0.5.0").unwrap(),
                notes: String::new(),
                html_url: String::new(),
                assets: Vec::new(),
            },
            asset: ReleaseAsset {
                name: "GoForBuddy-0.5.0-windows-x64-portable.zip".to_string(),
                download_url: "http://example.com/pkg.zip".to_string(),
                size: 10,
            },
            checksums: ReleaseAsset {
                name: CHECKSUMS_ASSET.to_string(),
                download_url: "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt".to_string(),
                size: 10,
            },
        };
        assert!(matches!(
            client
                .download_verified(&bad_asset, dir.path(), |_, _| {})
                .await,
            Err(UpdateError::InsecureUrl(url)) if url == "http://example.com/pkg.zip"
        ));

        let bad_checksums = UpdatePlan {
            checksums: ReleaseAsset {
                name: CHECKSUMS_ASSET.to_string(),
                download_url: "http://127.0.0.1:9999/SHA256SUMS.txt".to_string(),
                size: 10,
            },
            asset: ReleaseAsset {
                name: "GoForBuddy-0.5.0-windows-x64-portable.zip".to_string(),
                download_url: "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-windows-x64-portable.zip".to_string(),
                size: 10,
            },
            ..bad_asset
        };
        assert!(matches!(
            client
                .download_verified(&bad_checksums, dir.path(), |_, _| {})
                .await,
            Err(UpdateError::InsecureUrl(url)) if url == "http://127.0.0.1:9999/SHA256SUMS.txt"
        ));
    }

    #[tokio::test]
    async fn from_env_malformed_url_fails_closed_and_redacts_secret() {
        use crate::update::{ReleaseAsset, CHECKSUMS_ASSET};

        let current = Version::parse("0.4.2").unwrap();
        let mut env_map = BTreeMap::new();
        env_map.insert(RELEASES_API_ENV.to_string(), "not a url".to_string());
        let client = UpdateClient::from_env(&env_map, current);

        assert!(matches!(
            client.fetch_latest().await,
            Err(UpdateError::InsecureUrl(_))
        ));
        assert!(matches!(
            client.check(&Platform::WindowsX64).await,
            Err(UpdateError::InsecureUrl(_))
        ));

        let dir = tempfile::tempdir().unwrap();
        let valid_plan = UpdatePlan {
            release: ReleaseInfo {
                tag: "v0.5.0".to_string(),
                version: Version::parse("0.5.0").unwrap(),
                notes: String::new(),
                html_url: String::new(),
                assets: Vec::new(),
            },
            asset: ReleaseAsset {
                name: "GoForBuddy-0.5.0-windows-x64-portable.zip".to_string(),
                download_url: "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-windows-x64-portable.zip".to_string(),
                size: 10,
            },
            checksums: ReleaseAsset {
                name: CHECKSUMS_ASSET.to_string(),
                download_url: "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt".to_string(),
                size: 10,
            },
        };
        assert!(matches!(
            client
                .download_verified(&valid_plan, dir.path(), |_, _| {})
                .await,
            Err(UpdateError::InsecureUrl(_))
        ));

        let mut secret_env = BTreeMap::new();
        secret_env.insert(
            RELEASES_API_ENV.to_string(),
            "not a url token=supersecret123456".to_string(),
        );
        let secret_client = UpdateClient::from_env(&secret_env, current);
        let Err(UpdateError::InsecureUrl(msg)) = secret_client.fetch_latest().await else {
            panic!("expected InsecureUrl for malformed URL with secret");
        };
        assert!(!msg.contains("supersecret123456"));
        assert!(msg.contains("token=<redacted>"));
    }
}
