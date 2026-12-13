use std::{
    collections::{BTreeMap, HashSet},
    fmt::{self, Write as _},
    fs::File,
    io::Read,
    path::Path,
};

use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

use crate::redact::Redactor;

pub(crate) fn redact_untrusted(text: &str) -> String {
    Redactor::new(std::iter::empty::<&str>()).redact(text)
}

pub const DEFAULT_RELEASES_API: &str =
    "https://api.github.com/repos/westzhao13/go-for-buddy/releases/latest";
pub const DEFAULT_WEB_LATEST_URL: &str =
    "https://github.com/westzhao13/go-for-buddy/releases/latest";
pub const RELEASES_API_ENV: &str = "GOFORBUDDY_UPDATE_API";
pub const CHECKSUMS_ASSET: &str = "SHA256SUMS.txt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim();
        let stripped = trimmed.strip_prefix('v').unwrap_or(trimmed);
        let mut parts = stripped.split('.');
        let major = parse_component(parts.next()?)?;
        let minor = parse_component(parts.next()?)?;
        let patch = parse_component(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

fn parse_component(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: Version,
    pub notes: String,
    pub html_url: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Platform {
    MacOS { arch: String },
    WindowsX64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePlan {
    pub release: ReleaseInfo,
    pub asset: ReleaseAsset,
    pub checksums: ReleaseAsset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate { latest: Version },
    Available(Box<UpdatePlan>),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateError {
    #[error("网络请求失败：{0}")]
    Network(String),
    #[error("GitHub 接口限流，请稍后再试")]
    RateLimited,
    #[error("GitHub 接口返回 HTTP {0}")]
    Http(u16),
    #[error("更新信息格式无法识别")]
    Decode,
    #[error("未找到正式发布版本")]
    NoRelease,
    #[error("最新版本是预发布或草稿，已忽略")]
    NotEligible,
    #[error("该版本没有适用于本机的安装包")]
    MissingAsset,
    #[error("安装包校验失败（SHA-256 不匹配）")]
    ChecksumMismatch,
    #[error("安装包大小超出限制")]
    TooLarge,
    #[error("下载地址不安全：{0}")]
    InsecureUrl(String),
    #[error("本地文件读写失败：{0}")]
    Io(String),
    #[error("{0}")]
    Install(String),
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

pub fn parse_release(data: &[u8]) -> Result<ReleaseInfo, UpdateError> {
    let raw: RawRelease = serde_json::from_slice(data).map_err(|_| UpdateError::Decode)?;
    if raw.draft || raw.prerelease {
        return Err(UpdateError::NotEligible);
    }
    let version = Version::parse(&raw.tag_name).ok_or(UpdateError::Decode)?;
    let assets = raw
        .assets
        .into_iter()
        .map(|asset| ReleaseAsset {
            name: asset.name,
            download_url: asset.browser_download_url,
            size: asset.size,
        })
        .collect();

    Ok(ReleaseInfo {
        tag: raw.tag_name,
        version,
        notes: raw.body.unwrap_or_default(),
        html_url: raw.html_url.unwrap_or_default(),
        assets,
    })
}

#[derive(Deserialize)]
struct RawWebTag {
    tag_name: String,
}

pub fn parse_web_tag(data: &[u8], final_url: Option<&str>) -> Option<(String, Version)> {
    if let Ok(raw) = serde_json::from_slice::<RawWebTag>(data) {
        if let Some(version) = Version::parse(&raw.tag_name) {
            return Some((raw.tag_name, version));
        }
    }
    if let Some(url_str) = final_url {
        if let Ok(parsed) = Url::parse(url_str) {
            if let Some(mut segments) = parsed.path_segments() {
                while let Some(seg) = segments.next() {
                    if seg == "releases" && segments.next() == Some("tag") {
                        if let Some(tag) = segments.next() {
                            if let Some(version) = Version::parse(tag) {
                                return Some((tag.to_string(), version));
                            }
                        }
                        break;
                    }
                }
            }
        }
    }
    None
}

pub fn parse_expanded_assets(html: &str, tag: &str, base_url: &Url) -> Vec<ReleaseAsset> {
    let marker = format!("/releases/download/{tag}/");
    let re = Regex::new(r#"href="([^"]+)""#).expect("valid href regex");
    let mut seen = HashSet::new();
    let mut assets = Vec::new();

    for cap in re.captures_iter(html) {
        let Some(href_match) = cap.get(1) else {
            continue;
        };
        let href = href_match.as_str().replace("&amp;", "&");
        let Ok(resolved) = base_url.join(&href) else {
            continue;
        };
        let path = resolved.path();
        let Some((_, remainder)) = path.split_once(&marker) else {
            continue;
        };
        if remainder.is_empty() || remainder.contains('/') {
            continue;
        }
        if !seen.insert(remainder.to_string()) {
            continue;
        }
        assets.push(ReleaseAsset {
            name: remainder.to_string(),
            download_url: resolved.into(),
            size: 0,
        });
    }
    assets
}

pub fn expected_asset_name(platform: &Platform, version: Version) -> String {
    match platform {
        Platform::MacOS { arch } => format!("GoForBuddy-{version}-{arch}.dmg"),
        Platform::WindowsX64 => format!("GoForBuddy-{version}-windows-x64-portable.zip"),
    }
}

pub fn evaluate(
    current: Version,
    release: ReleaseInfo,
    platform: &Platform,
) -> Result<CheckOutcome, UpdateError> {
    if release.version <= current {
        return Ok(CheckOutcome::UpToDate {
            latest: release.version,
        });
    }

    let wanted = expected_asset_name(platform, release.version);
    let asset = release
        .assets
        .iter()
        .find(|item| item.name == wanted)
        .cloned()
        .ok_or(UpdateError::MissingAsset)?;
    let checksums = release
        .assets
        .iter()
        .find(|item| item.name == CHECKSUMS_ASSET)
        .cloned()
        .ok_or(UpdateError::MissingAsset)?;

    Ok(CheckOutcome::Available(Box::new(UpdatePlan {
        release,
        asset,
        checksums,
    })))
}

pub fn parse_checksums(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(rest) = parts.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let rest = rest.trim_start();
        let name = rest.strip_prefix('*').unwrap_or(rest).trim();
        if name.is_empty() {
            continue;
        }
        map.insert(name.to_string(), hash.to_ascii_lowercase());
    }
    map
}

pub fn sha256_file_hex(path: &Path) -> Result<String, UpdateError> {
    let mut file =
        File::open(path).map_err(|error| UpdateError::Io(redact_untrusted(&error.to_string())))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|error| UpdateError::Io(redact_untrusted(&error.to_string())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

pub fn ensure_allowed_url(url: &str, allow_loopback_http: bool) -> Result<(), UpdateError> {
    let parsed = Url::parse(url).map_err(|_| UpdateError::InsecureUrl(redact_untrusted(url)))?;
    let Some(host) = parsed.host_str() else {
        return Err(UpdateError::InsecureUrl(redact_untrusted(url)));
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty() {
        return Err(UpdateError::InsecureUrl(redact_untrusted(url)));
    }

    let allowed = match parsed.scheme() {
        "https" => {
            if allow_loopback_http {
                true
            } else {
                host == "github.com"
                    || host == "api.github.com"
                    || (host.len() > ".githubusercontent.com".len()
                        && !host.starts_with('.')
                        && host.ends_with(".githubusercontent.com"))
            }
        }
        "http" => allow_loopback_http && (host == "127.0.0.1" || host == "localhost"),
        _ => false,
    };

    if allowed {
        Ok(())
    } else {
        Err(UpdateError::InsecureUrl(redact_untrusted(url)))
    }
}
