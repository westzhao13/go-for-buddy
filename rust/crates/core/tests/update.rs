use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use goforbuddy_core::update::{
    ensure_allowed_url, evaluate, expected_asset_name, parse_checksums, parse_expanded_assets,
    parse_release, parse_web_tag, sha256_file_hex, CheckOutcome, Platform, UpdateError, Version,
    CHECKSUMS_ASSET,
};
use serde::Deserialize;
use serde_json::Value;
use tempfile::tempdir;

const UPDATE_FIXTURE_RELATIVE_PATH: &str = "tests/contracts/update_fixtures.json";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateFixtures {
    version_compare: Vec<VersionCompareCase>,
    invalid_versions: Vec<String>,
    release: Value,
    expected_assets: BTreeMap<String, String>,
    checksums: ChecksumsFixture,
    urls: UrlsFixture,
}

#[derive(Deserialize)]
struct VersionCompareCase {
    a: String,
    b: String,
    order: i8,
}

#[derive(Deserialize)]
struct ChecksumsFixture {
    text: String,
    expected: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UrlsFixture {
    prod_allowed: Vec<String>,
    prod_rejected: Vec<String>,
    override_allowed: Vec<String>,
    override_rejected: Vec<String>,
}

fn update_fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("core crate must be nested three levels below the repository root")
        .join(UPDATE_FIXTURE_RELATIVE_PATH)
}

fn load_fixtures() -> UpdateFixtures {
    let path = update_fixture_path();
    let raw = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "failed to read update fixtures at {}: {error}",
            path.display()
        )
    });
    serde_json::from_str(&raw).expect("update fixtures must be valid JSON")
}

#[test]
fn version_compare_matches_fixture() {
    let fixtures = load_fixtures();
    assert!(!fixtures.version_compare.is_empty());

    for case in &fixtures.version_compare {
        let a = Version::parse(&case.a)
            .unwrap_or_else(|| panic!("expected valid version for a={:?}", case.a));
        let b = Version::parse(&case.b)
            .unwrap_or_else(|| panic!("expected valid version for b={:?}", case.b));
        let actual = match a.cmp(&b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
        assert_eq!(
            actual, case.order,
            "version compare mismatch for {:?} vs {:?}",
            case.a, case.b
        );
    }
}

#[test]
fn invalid_versions_are_rejected() {
    let fixtures = load_fixtures();
    assert!(!fixtures.invalid_versions.is_empty());

    for raw in &fixtures.invalid_versions {
        assert_eq!(
            Version::parse(raw),
            None,
            "expected invalid version to be rejected: {raw:?}"
        );
    }
}

#[test]
fn parse_release_reads_fixture() {
    let fixtures = load_fixtures();
    let bytes = serde_json::to_vec(&fixtures.release).expect("release must serialize");

    let release = parse_release(&bytes).expect("fixture release must parse");
    assert_eq!(release.tag, "v0.5.0");
    assert_eq!(release.version, Version::parse("0.5.0").unwrap());
    assert_eq!(release.version.to_string(), "0.5.0");
    assert_eq!(release.assets.len(), 3);
    assert!(release.notes.contains("更新内容"));
    assert_eq!(
        release.html_url,
        "https://github.com/westzhao13/go-for-buddy/releases/tag/v0.5.0"
    );
}

#[test]
fn prerelease_and_draft_are_rejected() {
    let fixtures = load_fixtures();

    let mut draft_release = fixtures.release.clone();
    draft_release["draft"] = Value::Bool(true);
    let draft_bytes = serde_json::to_vec(&draft_release).unwrap();
    assert_eq!(parse_release(&draft_bytes), Err(UpdateError::NotEligible));

    let mut pre_release = fixtures.release.clone();
    pre_release["prerelease"] = Value::Bool(true);
    let pre_bytes = serde_json::to_vec(&pre_release).unwrap();
    assert_eq!(parse_release(&pre_bytes), Err(UpdateError::NotEligible));
}

#[test]
fn expected_asset_names_match_fixture() {
    let fixtures = load_fixtures();
    let version = Version::parse("0.5.0").unwrap();

    assert_eq!(
        expected_asset_name(
            &Platform::MacOS {
                arch: "arm64".to_string()
            },
            version
        ),
        fixtures.expected_assets["macos-arm64"]
    );
    assert_eq!(
        expected_asset_name(
            &Platform::MacOS {
                arch: "x86_64".to_string()
            },
            version
        ),
        fixtures.expected_assets["macos-x86_64"]
    );
    assert_eq!(
        expected_asset_name(&Platform::WindowsX64, version),
        fixtures.expected_assets["windows-x64"]
    );
}

#[test]
fn evaluate_returns_available_with_matching_assets() {
    let fixtures = load_fixtures();
    let release = parse_release(&serde_json::to_vec(&fixtures.release).unwrap()).unwrap();
    let current = Version::parse("0.4.2").unwrap();

    let outcome = evaluate(current, release, &Platform::WindowsX64).expect("should be available");
    let CheckOutcome::Available(plan) = outcome else {
        panic!("expected Available, got {outcome:?}");
    };
    assert_eq!(plan.release.version, Version::parse("0.5.0").unwrap());
    assert_eq!(plan.asset.name, fixtures.expected_assets["windows-x64"]);
    assert_eq!(plan.checksums.name, CHECKSUMS_ASSET);
}

#[test]
fn evaluate_up_to_date_when_equal_or_newer() {
    let fixtures = load_fixtures();
    let bytes = serde_json::to_vec(&fixtures.release).unwrap();
    let latest = Version::parse("0.5.0").unwrap();

    let equal = evaluate(
        Version::parse("0.5.0").unwrap(),
        parse_release(&bytes).unwrap(),
        &Platform::WindowsX64,
    )
    .expect("equal version must be up to date");
    assert_eq!(equal, CheckOutcome::UpToDate { latest });

    let newer = evaluate(
        Version::parse("0.6.0").unwrap(),
        parse_release(&bytes).unwrap(),
        &Platform::WindowsX64,
    )
    .expect("newer version must be up to date");
    assert_eq!(newer, CheckOutcome::UpToDate { latest });
}

#[test]
fn evaluate_up_to_date_ignores_missing_asset() {
    let fixtures = load_fixtures();
    let release = parse_release(&serde_json::to_vec(&fixtures.release).unwrap()).unwrap();
    let current = Version::parse("0.5.0").unwrap();
    let intel_mac = Platform::MacOS {
        arch: "x86_64".to_string(),
    };

    let outcome = evaluate(current, release, &intel_mac)
        .expect("up-to-date check must succeed even when current platform asset is absent");
    assert_eq!(
        outcome,
        CheckOutcome::UpToDate {
            latest: Version::parse("0.5.0").unwrap()
        }
    );
}

#[test]
fn evaluate_missing_asset_or_checksums_is_error() {
    let fixtures = load_fixtures();
    let bytes = serde_json::to_vec(&fixtures.release).unwrap();
    let current = Version::parse("0.4.2").unwrap();

    // Missing platform asset (x86_64 dmg is absent from fixture).
    let missing_platform = evaluate(
        current,
        parse_release(&bytes).unwrap(),
        &Platform::MacOS {
            arch: "x86_64".to_string(),
        },
    );
    assert_eq!(missing_platform, Err(UpdateError::MissingAsset));

    // Missing SHA256SUMS.txt.
    let mut no_checksums = parse_release(&bytes).unwrap();
    no_checksums
        .assets
        .retain(|asset| asset.name != CHECKSUMS_ASSET);
    let missing_checksums = evaluate(current, no_checksums, &Platform::WindowsX64);
    assert_eq!(missing_checksums, Err(UpdateError::MissingAsset));
}

#[test]
fn checksums_parse_matches_fixture() {
    let fixtures = load_fixtures();
    let actual = parse_checksums(&fixtures.checksums.text);
    assert_eq!(actual, fixtures.checksums.expected);
}

#[test]
fn sha256_file_hex_of_known_bytes() {
    let dir = tempdir().unwrap();
    let file_path = dir.path().join("sample.bin");
    fs::write(&file_path, b"abc").unwrap();

    let digest = sha256_file_hex(&file_path).expect("sha256 should succeed");
    assert_eq!(
        digest,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn allowed_and_rejected_urls_match_fixture() {
    let fixtures = load_fixtures();

    for url in &fixtures.urls.prod_allowed {
        assert!(
            ensure_allowed_url(url, false).is_ok(),
            "expected prod URL to be allowed: {url}"
        );
    }
    for url in &fixtures.urls.prod_rejected {
        assert!(
            matches!(
                ensure_allowed_url(url, false),
                Err(UpdateError::InsecureUrl(_))
            ),
            "expected prod URL to be rejected: {url}"
        );
    }
    for url in &fixtures.urls.override_allowed {
        assert!(
            ensure_allowed_url(url, true).is_ok(),
            "expected override URL to be allowed: {url}"
        );
    }
    for url in &fixtures.urls.override_rejected {
        assert!(
            matches!(
                ensure_allowed_url(url, true),
                Err(UpdateError::InsecureUrl(_))
            ),
            "expected override URL to be rejected: {url}"
        );
    }
}

#[test]
fn error_display_messages_match_spec() {
    assert_eq!(
        UpdateError::RateLimited.to_string(),
        "GitHub 接口限流，请稍后再试"
    );
    assert_eq!(UpdateError::NoRelease.to_string(), "未找到正式发布版本");
    assert_eq!(
        UpdateError::NotEligible.to_string(),
        "最新版本是预发布或草稿，已忽略"
    );
    assert_eq!(
        UpdateError::MissingAsset.to_string(),
        "该版本没有适用于本机的安装包"
    );
    assert_eq!(
        UpdateError::ChecksumMismatch.to_string(),
        "安装包校验失败（SHA-256 不匹配）"
    );
    assert_eq!(UpdateError::TooLarge.to_string(), "安装包大小超出限制");
    assert_eq!(
        UpdateError::InsecureUrl("http://example.com".to_string()).to_string(),
        "下载地址不安全：http://example.com"
    );
}

#[test]
fn insecure_url_error_redacts_embedded_secrets() {
    let raw = "http://example.com/releases/latest?token=supersecret123456&user=alice@example.com";
    let err = ensure_allowed_url(raw, false).expect_err("insecure HTTP URL must fail");
    let UpdateError::InsecureUrl(redacted) = err else {
        panic!("expected InsecureUrl, got {err:?}");
    };
    assert!(
        !redacted.contains("supersecret123456"),
        "token must be redacted: {redacted}"
    );
    assert!(
        !redacted.contains("alice@example.com"),
        "email must be redacted: {redacted}"
    );
    assert!(
        redacted.contains("token=<redacted>"),
        "expected token redaction marker: {redacted}"
    );
}

#[test]
fn parse_web_tag_supports_json_and_redirect_url() {
    let from_json = parse_web_tag(
        br#"{"id":1,"tag_name":"v0.5.0"}"#,
        Some("https://github.com/westzhao13/go-for-buddy/releases/latest"),
    )
    .expect("json tag_name must parse");
    assert_eq!(from_json.0, "v0.5.0");
    assert_eq!(from_json.1, Version::parse("0.5.0").unwrap());

    let from_url = parse_web_tag(
        b"<html>release</html>",
        Some("https://github.com/westzhao13/go-for-buddy/releases/tag/v0.6.1"),
    )
    .expect("redirect URL tag must parse");
    assert_eq!(from_url.0, "v0.6.1");
    assert_eq!(from_url.1, Version::parse("0.6.1").unwrap());
}

#[test]
fn parse_expanded_assets_extracts_matching_tag_downloads() {
    let html = r#"
    <div>
      <a href="/westzhao13/go-for-buddy/archive/refs/tags/v0.5.0.zip">src</a>
      <a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-windows-x64-portable.zip" rel="nofollow">zip</a>
      <a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-windows-x64-portable.zip">dup</a>
      <a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt?foo=1">sums</a>
      <a href="/westzhao13/go-for-buddy/releases/download/v0.4.0/old.zip">other</a>
    </div>
    "#;
    let base = url::Url::parse(
        "https://github.com/westzhao13/go-for-buddy/releases/expanded_assets/v0.5.0",
    )
    .unwrap();
    let assets = parse_expanded_assets(html, "v0.5.0", &base);
    let names: Vec<&str> = assets.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "GoForBuddy-0.5.0-windows-x64-portable.zip",
            "SHA256SUMS.txt"
        ]
    );
    assert_eq!(
        assets[0].download_url,
        "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-windows-x64-portable.zip"
    );
    assert_eq!(
        assets[1].download_url,
        "https://github.com/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt?foo=1"
    );
}
