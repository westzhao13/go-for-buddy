use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use axum::{
    body::Body,
    extract::State,
    http::{header, Request, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use goforbuddy_core::{
    update::{
        CheckOutcome, Platform, ReleaseAsset, ReleaseInfo, UpdateError, UpdatePlan, Version,
        CHECKSUMS_ASSET, RELEASES_API_ENV,
    },
    update_client::{
        UpdateClient, DOWNLOAD_TIMEOUT, MAX_CHECKSUMS_BYTES, MAX_PACKAGE_BYTES, MAX_RELEASE_BYTES,
    },
};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};
use url::Url;

const UPDATE_FIXTURE_RELATIVE_PATH: &str = "tests/contracts/update_fixtures.json";

#[derive(Clone)]
struct MockReply {
    status: StatusCode,
    location: Option<String>,
    body: Vec<u8>,
}

impl MockReply {
    fn json(status: StatusCode, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            location: None,
            body: body.into(),
        }
    }

    fn redirect(location: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FOUND,
            location: Some(location.into()),
            body: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct CapturedRequest {
    method: String,
    path: String,
    accept: Option<String>,
    user_agent: Option<String>,
}

struct ServerState {
    reply: MockReply,
    requests: Mutex<Vec<CapturedRequest>>,
}

struct MockServer {
    base_url: String,
    state: Arc<ServerState>,
    task: JoinHandle<()>,
}

impl MockServer {
    fn requests(&self) -> Vec<CapturedRequest> {
        self.state.requests.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_server(reply: MockReply) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let state = Arc::new(ServerState {
        reply,
        requests: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .fallback(handle_request)
        .with_state(Arc::clone(&state));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    MockServer {
        base_url: format!("http://127.0.0.1:{}", address.port()),
        state,
        task,
    }
}

async fn handle_request(State(state): State<Arc<ServerState>>, request: Request<Body>) -> Response {
    let (parts, _) = request.into_parts();
    state.requests.lock().unwrap().push(CapturedRequest {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        accept: header_value(&parts.headers, header::ACCEPT),
        user_agent: header_value(&parts.headers, header::USER_AGENT),
    });

    if let Some(location) = &state.reply.location {
        return (
            state.reply.status,
            [(header::LOCATION, location.clone())],
            Body::empty(),
        )
            .into_response();
    }

    (
        state.reply.status,
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(state.reply.body.clone()),
    )
        .into_response()
}

fn header_value(headers: &header::HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

fn fixture_release_value() -> Value {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .expect("core crate must be nested three levels below the repository root")
        .join(UPDATE_FIXTURE_RELATIVE_PATH);
    let raw = fs::read_to_string(&path).expect("update fixture must be readable");
    let root: Value = serde_json::from_str(&raw).expect("update fixture must be valid JSON");
    root["release"].clone()
}

fn release_json_with_base(base_url: &str) -> Vec<u8> {
    let mut release = fixture_release_value();
    if let Some(assets) = release["assets"].as_array_mut() {
        for asset in assets {
            if let Some(name) = asset["name"].as_str().map(str::to_string) {
                asset["browser_download_url"] = Value::String(format!("{base_url}/assets/{name}"));
            }
        }
    }
    serde_json::to_vec(&release).unwrap()
}

fn client_for(server: &MockServer, current: &str) -> UpdateClient {
    let endpoint = Url::parse(&format!("{}/releases/latest", server.base_url)).unwrap();
    UpdateClient::with_endpoint(endpoint, Version::parse(current).unwrap(), true)
}

#[tokio::test]
async fn fetch_sends_github_headers() {
    let body = serde_json::to_vec(&fixture_release_value()).unwrap();
    let server = spawn_server(MockReply::json(StatusCode::OK, body)).await;

    let release = client_for(&server, "0.4.2")
        .fetch_latest()
        .await
        .expect("fetch_latest must succeed");

    assert_eq!(release.version, Version::parse("0.5.0").unwrap());
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/releases/latest");
    assert_eq!(
        requests[0].accept.as_deref(),
        Some("application/vnd.github+json")
    );
    assert_eq!(requests[0].user_agent.as_deref(), Some("GoForBuddy/0.4.2"));
}

#[tokio::test]
async fn rate_limited_status_maps_to_rate_limited() {
    for status in [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS] {
        let server = spawn_server(MockReply::json(status, b"{}".to_vec())).await;

        let err = client_for(&server, "0.4.2")
            .fetch_latest()
            .await
            .expect_err("rate limited status must fail");

        assert_eq!(err, UpdateError::RateLimited);
    }
}

#[tokio::test]
async fn not_found_maps_to_no_release() {
    let server = spawn_server(MockReply::json(StatusCode::NOT_FOUND, b"{}".to_vec())).await;

    let err = client_for(&server, "0.4.2")
        .fetch_latest()
        .await
        .expect_err("404 must fail");

    assert_eq!(err, UpdateError::NoRelease);
}

#[tokio::test]
async fn check_available_against_mock_release() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", address.port());
    let body = release_json_with_base(&base_url);
    let state = Arc::new(ServerState {
        reply: MockReply::json(StatusCode::OK, body),
        requests: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .fallback(handle_request)
        .with_state(Arc::clone(&state));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let endpoint = Url::parse(&format!("{base_url}/releases/latest")).unwrap();
    let client = UpdateClient::with_endpoint(endpoint, Version::parse("0.4.2").unwrap(), true);
    let outcome = client
        .check(&Platform::WindowsX64)
        .await
        .expect("check must succeed");

    task.abort();

    let CheckOutcome::Available(plan) = outcome else {
        panic!("expected Available, got {outcome:?}");
    };
    assert_eq!(plan.release.version, Version::parse("0.5.0").unwrap());
    assert_eq!(plan.asset.name, "GoForBuddy-0.5.0-windows-x64-portable.zip");
    assert_eq!(
        plan.asset.download_url,
        format!("{base_url}/assets/GoForBuddy-0.5.0-windows-x64-portable.zip")
    );
    assert_eq!(plan.checksums.name, CHECKSUMS_ASSET);
}

#[tokio::test]
async fn check_rejects_https_to_http_redirect() {
    let server = spawn_server(MockReply::redirect("http://example.com/evil.json")).await;

    let err = client_for(&server, "0.4.2")
        .check(&Platform::WindowsX64)
        .await
        .expect_err("redirect to disallowed HTTP host must fail");

    assert!(
        matches!(err, UpdateError::InsecureUrl(ref url) if url.contains("http://example.com/evil.json")),
        "expected InsecureUrl pointing at redirect target, got {err:?}"
    );
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn from_env_overrides_endpoint() {
    let body = serde_json::to_vec(&fixture_release_value()).unwrap();
    let server = spawn_server(MockReply::json(StatusCode::OK, body)).await;

    let mut env_map = BTreeMap::new();
    env_map.insert(
        RELEASES_API_ENV.to_string(),
        format!("{}/custom/latest", server.base_url),
    );
    let client = UpdateClient::from_env(&env_map, Version::parse("0.4.2").unwrap());

    let release = client
        .fetch_latest()
        .await
        .expect("from_env client must query overridden loopback endpoint");
    assert_eq!(release.version, Version::parse("0.5.0").unwrap());
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/custom/latest");
}

#[tokio::test]
async fn oversized_release_body_maps_to_too_large() {
    let body = vec![b' '; (MAX_RELEASE_BYTES as usize) + 1];
    let server = spawn_server(MockReply::json(StatusCode::OK, body)).await;

    let err = client_for(&server, "0.4.2")
        .fetch_latest()
        .await
        .expect_err("oversized release payload must fail");

    assert_eq!(err, UpdateError::TooLarge);
}

const SAMPLE_ASSET_NAME: &str = "GoForBuddy-0.5.0-windows-x64-portable.zip";
const SAMPLE_PACKAGE_BYTES: &[u8] = b"package-bytes";
const SAMPLE_PACKAGE_SHA256: &str =
    "9d7ec3059a3be4a437e8028d9a498f2fd4adfa7183af52ecc712704ee1dc8260";

struct RoutedState {
    routes: BTreeMap<String, MockReply>,
    requests: Mutex<Vec<CapturedRequest>>,
}

struct RoutedServer {
    base_url: String,
    state: Arc<RoutedState>,
    task: JoinHandle<()>,
}

impl RoutedServer {
    fn requests(&self) -> Vec<CapturedRequest> {
        self.state.requests.lock().unwrap().clone()
    }
}

impl Drop for RoutedServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_routed_server(routes: BTreeMap<String, MockReply>) -> RoutedServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let state = Arc::new(RoutedState {
        routes,
        requests: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .fallback(handle_routed_request)
        .with_state(Arc::clone(&state));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    RoutedServer {
        base_url: format!("http://127.0.0.1:{}", address.port()),
        state,
        task,
    }
}

async fn handle_routed_request(
    State(state): State<Arc<RoutedState>>,
    request: Request<Body>,
) -> Response {
    let (parts, _) = request.into_parts();
    let path = parts.uri.path().to_string();
    state.requests.lock().unwrap().push(CapturedRequest {
        method: parts.method.to_string(),
        path: path.clone(),
        accept: header_value(&parts.headers, header::ACCEPT),
        user_agent: header_value(&parts.headers, header::USER_AGENT),
    });

    let Some(reply) = state.routes.get(&path) else {
        return (StatusCode::NOT_FOUND, Body::empty()).into_response();
    };
    if let Some(location) = &reply.location {
        return (
            reply.status,
            [(header::LOCATION, location.clone())],
            Body::empty(),
        )
            .into_response();
    }

    (reply.status, Body::from(reply.body.clone())).into_response()
}

struct RawHttpServer {
    base_url: String,
    task: JoinHandle<()>,
}

impl Drop for RawHttpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_raw_http_server(raw_response: Vec<u8>, hold_open: bool) -> RawHttpServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let resp = raw_response.clone();
            tokio::spawn(async move {
                let mut req_buf = [0u8; 4096];
                let _ = stream.read(&mut req_buf).await;
                let _ = stream.write_all(&resp).await;
                let _ = stream.flush().await;
                if hold_open {
                    let _ = stream.read(&mut req_buf).await;
                } else {
                    let _ = stream.shutdown().await;
                }
            });
        }
    });

    RawHttpServer {
        base_url: format!("http://127.0.0.1:{}", address.port()),
        task,
    }
}

fn sample_plan(checksums_url: String, asset_url: String) -> UpdatePlan {
    UpdatePlan {
        release: ReleaseInfo {
            tag: "v0.5.0".to_string(),
            version: Version::parse("0.5.0").unwrap(),
            notes: "release notes".to_string(),
            html_url: "https://github.com/westzhao13/go-for-buddy/releases/tag/v0.5.0".to_string(),
            assets: Vec::new(),
        },
        asset: ReleaseAsset {
            name: SAMPLE_ASSET_NAME.to_string(),
            download_url: asset_url,
            size: SAMPLE_PACKAGE_BYTES.len() as u64,
        },
        checksums: ReleaseAsset {
            name: CHECKSUMS_ASSET.to_string(),
            download_url: checksums_url,
            size: 128,
        },
    }
}

fn loopback_client(base_url: &str) -> UpdateClient {
    let endpoint = Url::parse(&format!("{base_url}/releases/latest")).unwrap();
    UpdateClient::with_endpoint(endpoint, Version::parse("0.4.2").unwrap(), true)
}

fn dir_entry_names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test]
async fn download_verified_writes_file_when_checksum_matches() {
    assert_eq!(DOWNLOAD_TIMEOUT.as_secs(), 300);
    assert_eq!(MAX_CHECKSUMS_BYTES, 64 * 1024);
    assert_eq!(MAX_PACKAGE_BYTES, 100 * 1024 * 1024);

    let checksums_body = format!("{SAMPLE_PACKAGE_SHA256}  {SAMPLE_ASSET_NAME}\n");
    let mut routes = BTreeMap::new();
    routes.insert(
        format!("/assets/{CHECKSUMS_ASSET}"),
        MockReply::json(StatusCode::OK, checksums_body.into_bytes()),
    );
    routes.insert(
        format!("/assets/{SAMPLE_ASSET_NAME}"),
        MockReply::json(StatusCode::OK, SAMPLE_PACKAGE_BYTES.to_vec()),
    );
    let server = spawn_routed_server(routes).await;
    let plan = sample_plan(
        format!("{}/assets/{CHECKSUMS_ASSET}", server.base_url),
        format!("{}/assets/{SAMPLE_ASSET_NAME}", server.base_url),
    );

    let dir = tempfile::tempdir().unwrap();
    let mut progress = Vec::new();
    let path = loopback_client(&server.base_url)
        .download_verified(&plan, dir.path(), |got, total| {
            progress.push((got, total));
        })
        .await
        .expect("download_verified must succeed when checksum matches");

    assert_eq!(path, dir.path().join(SAMPLE_ASSET_NAME));
    assert_eq!(fs::read(&path).unwrap(), SAMPLE_PACKAGE_BYTES);
    assert_eq!(dir_entry_names(dir.path()), vec![SAMPLE_ASSET_NAME]);
    assert_eq!(
        progress.last().copied(),
        Some((
            SAMPLE_PACKAGE_BYTES.len() as u64,
            Some(SAMPLE_PACKAGE_BYTES.len() as u64)
        ))
    );
}

#[tokio::test]
async fn download_checksum_mismatch_deletes_file() {
    let wrong_hash = "0".repeat(64);
    let checksums_body = format!("{wrong_hash}  {SAMPLE_ASSET_NAME}\n");
    let mut routes = BTreeMap::new();
    routes.insert(
        format!("/assets/{CHECKSUMS_ASSET}"),
        MockReply::json(StatusCode::OK, checksums_body.into_bytes()),
    );
    routes.insert(
        format!("/assets/{SAMPLE_ASSET_NAME}"),
        MockReply::json(StatusCode::OK, SAMPLE_PACKAGE_BYTES.to_vec()),
    );
    let server = spawn_routed_server(routes).await;
    let plan = sample_plan(
        format!("{}/assets/{CHECKSUMS_ASSET}", server.base_url),
        format!("{}/assets/{SAMPLE_ASSET_NAME}", server.base_url),
    );

    let dir = tempfile::tempdir().unwrap();
    let err = loopback_client(&server.base_url)
        .download_verified(&plan, dir.path(), |_, _| {})
        .await
        .expect_err("checksum mismatch must fail");

    assert_eq!(err, UpdateError::ChecksumMismatch);
    assert!(
        dir_entry_names(dir.path()).is_empty(),
        "temporary and target files must be removed on checksum mismatch"
    );
}

#[tokio::test]
async fn download_truncated_body_is_error_and_leaves_no_file() {
    let checksums_body = format!("{SAMPLE_PACKAGE_SHA256}  {SAMPLE_ASSET_NAME}\n");
    let mut routes = BTreeMap::new();
    routes.insert(
        format!("/assets/{CHECKSUMS_ASSET}"),
        MockReply::json(StatusCode::OK, checksums_body.into_bytes()),
    );
    let checksums_server = spawn_routed_server(routes).await;

    let truncated_response =
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n0123456789".to_vec();
    let raw_server = spawn_raw_http_server(truncated_response, false).await;

    let plan = sample_plan(
        format!("{}/assets/{CHECKSUMS_ASSET}", checksums_server.base_url),
        format!("{}/assets/{SAMPLE_ASSET_NAME}", raw_server.base_url),
    );

    let dir = tempfile::tempdir().unwrap();
    let err = loopback_client(&checksums_server.base_url)
        .download_verified(&plan, dir.path(), |_, _| {})
        .await
        .expect_err("truncated body must fail");

    assert!(
        matches!(err, UpdateError::Network(_)),
        "expected UpdateError::Network, got {err:?}"
    );
    assert!(
        dir_entry_names(dir.path()).is_empty(),
        "truncated download must leave no files behind"
    );
}

#[tokio::test]
async fn download_rejects_oversized_content_length() {
    let checksums_body = format!("{SAMPLE_PACKAGE_SHA256}  {SAMPLE_ASSET_NAME}\n");
    let mut routes = BTreeMap::new();
    routes.insert(
        format!("/assets/{CHECKSUMS_ASSET}"),
        MockReply::json(StatusCode::OK, checksums_body.into_bytes()),
    );
    let checksums_server = spawn_routed_server(routes).await;

    let oversized = MAX_PACKAGE_BYTES + 1;
    let raw_response =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {oversized}\r\nConnection: close\r\n\r\n")
            .into_bytes();
    let raw_server = spawn_raw_http_server(raw_response, true).await;

    let plan = sample_plan(
        format!("{}/assets/{CHECKSUMS_ASSET}", checksums_server.base_url),
        format!("{}/assets/{SAMPLE_ASSET_NAME}", raw_server.base_url),
    );

    let dir = tempfile::tempdir().unwrap();
    let err = loopback_client(&checksums_server.base_url)
        .download_verified(&plan, dir.path(), |_, _| {})
        .await
        .expect_err("oversized content-length must be rejected");

    assert_eq!(err, UpdateError::TooLarge);
    assert!(dir_entry_names(dir.path()).is_empty());
}

#[tokio::test]
async fn download_rejects_insecure_url() {
    let server = spawn_routed_server(BTreeMap::new()).await;
    let plan = sample_plan(
        format!("{}/assets/{CHECKSUMS_ASSET}", server.base_url),
        "http://example.com/x".to_string(),
    );

    let dir = tempfile::tempdir().unwrap();
    let err = loopback_client(&server.base_url)
        .download_verified(&plan, dir.path(), |_, _| {})
        .await
        .expect_err("insecure asset URL must be rejected before sending requests");

    assert!(
        matches!(err, UpdateError::InsecureUrl(ref url) if url == "http://example.com/x"),
        "expected InsecureUrl, got {err:?}"
    );
    assert!(
        server.requests().is_empty(),
        "server must receive zero requests when any plan URL is insecure"
    );
    assert!(dir_entry_names(dir.path()).is_empty());
}

#[tokio::test]
async fn download_rejects_https_to_http_redirect() {
    let checksums_body = format!("{SAMPLE_PACKAGE_SHA256}  {SAMPLE_ASSET_NAME}\n");
    let mut routes = BTreeMap::new();
    routes.insert(
        format!("/assets/{CHECKSUMS_ASSET}"),
        MockReply::json(StatusCode::OK, checksums_body.into_bytes()),
    );
    routes.insert(
        format!("/assets/{SAMPLE_ASSET_NAME}"),
        MockReply::redirect("http://example.com/evil.zip"),
    );
    let server = spawn_routed_server(routes).await;

    let plan = sample_plan(
        format!("{}/assets/{CHECKSUMS_ASSET}", server.base_url),
        format!("{}/assets/{SAMPLE_ASSET_NAME}", server.base_url),
    );

    let dir = tempfile::tempdir().unwrap();
    let err = loopback_client(&server.base_url)
        .download_verified(&plan, dir.path(), |_, _| {})
        .await
        .expect_err("redirect to disallowed HTTP URL must fail");

    assert!(
        matches!(err, UpdateError::InsecureUrl(ref url) if url.contains("http://example.com/evil.zip")),
        "expected InsecureUrl pointing at redirect target, got {err:?}"
    );
    assert!(dir_entry_names(dir.path()).is_empty());
}

#[tokio::test]
async fn download_missing_checksum_entry_skips_package_request() {
    let other_checksum = format!("{SAMPLE_PACKAGE_SHA256}  other-file.zip\n");
    let mut routes = BTreeMap::new();
    routes.insert(
        format!("/assets/{CHECKSUMS_ASSET}"),
        MockReply::json(StatusCode::OK, other_checksum.into_bytes()),
    );
    routes.insert(
        format!("/assets/{SAMPLE_ASSET_NAME}"),
        MockReply::json(StatusCode::OK, SAMPLE_PACKAGE_BYTES.to_vec()),
    );
    let server = spawn_routed_server(routes).await;

    let plan = sample_plan(
        format!("{}/assets/{CHECKSUMS_ASSET}", server.base_url),
        format!("{}/assets/{SAMPLE_ASSET_NAME}", server.base_url),
    );

    let dir = tempfile::tempdir().unwrap();
    let err = loopback_client(&server.base_url)
        .download_verified(&plan, dir.path(), |_, _| {})
        .await
        .expect_err("missing checksum entry must fail before downloading package");

    assert_eq!(err, UpdateError::ChecksumMismatch);
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, vec![format!("/assets/{CHECKSUMS_ASSET}")]);
    assert!(dir_entry_names(dir.path()).is_empty());
}

#[tokio::test]
async fn download_rejects_oversized_chunked_stream_and_deletes_part() {
    use axum::routing::get;
    use futures_util::stream;
    use std::convert::Infallible;

    let checksums_body = format!("{SAMPLE_PACKAGE_SHA256}  {SAMPLE_ASSET_NAME}\n");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", address.port());

    let checksums_route = format!("/assets/{CHECKSUMS_ASSET}");
    let asset_route = format!("/assets/{SAMPLE_ASSET_NAME}");
    let app = Router::new()
        .route(
            &checksums_route,
            get(move || {
                let body = checksums_body.clone();
                async move { (StatusCode::OK, body) }
            }),
        )
        .route(
            &asset_route,
            get(|| async {
                let chunks: Vec<Result<Vec<u8>, Infallible>> = vec![
                    Ok(vec![0x01; 400]),
                    Ok(vec![0x02; 400]),
                    Ok(vec![0x03; 400]),
                ];
                // Streaming body omits Content-Length, forcing chunked transfer encoding.
                (StatusCode::OK, Body::from_stream(stream::iter(chunks)))
            }),
        );
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let plan = sample_plan(
        format!("{base_url}/assets/{CHECKSUMS_ASSET}"),
        format!("{base_url}/assets/{SAMPLE_ASSET_NAME}"),
    );
    let dir = tempfile::tempdir().unwrap();
    let err = loopback_client(&base_url)
        .download_verified_with_limit(&plan, dir.path(), 1024, |_, _| {})
        .await
        .expect_err("oversized chunked stream must fail");

    task.abort();

    assert_eq!(err, UpdateError::TooLarge);
    assert!(
        dir_entry_names(dir.path()).is_empty(),
        "oversized chunked stream must leave no .part or final file behind"
    );
}

#[tokio::test]
async fn fetch_falls_back_to_web_release_when_rate_limited() {
    let mut routes = BTreeMap::new();
    routes.insert(
        "/api/latest".to_string(),
        MockReply::json(
            StatusCode::FORBIDDEN,
            br#"{"message":"rate limit"}"#.to_vec(),
        ),
    );
    routes.insert(
        "/releases/latest".to_string(),
        MockReply::redirect("/releases/tag/v0.5.0"),
    );
    routes.insert(
        "/releases/tag/v0.5.0".to_string(),
        MockReply::json(StatusCode::OK, br#"{"id":1,"tag_name":"v0.5.0"}"#.to_vec()),
    );
    routes.insert(
        "/releases/expanded_assets/v0.5.0".to_string(),
        MockReply::json(
            StatusCode::OK,
            br#"<a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/GoForBuddy-0.5.0-windows-x64-portable.zip">zip</a>
                <a href="/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt">sums</a>"#
                .to_vec(),
        ),
    );
    let server = spawn_routed_server(routes).await;

    let api_url = Url::parse(&format!("{}/api/latest", server.base_url)).unwrap();
    let web_url = Url::parse(&format!("{}/releases/latest", server.base_url)).unwrap();
    let client = UpdateClient::with_endpoint(api_url, Version::parse("0.4.2").unwrap(), true)
        .with_web_fallback(web_url);

    let outcome = client
        .check(&Platform::WindowsX64)
        .await
        .expect("rate-limited primary should fall back to web releases");
    let CheckOutcome::Available(plan) = outcome else {
        panic!("expected Available outcome, got {outcome:?}");
    };
    assert_eq!(plan.release.tag, "v0.5.0");
    assert_eq!(plan.asset.name, "GoForBuddy-0.5.0-windows-x64-portable.zip");
    assert_eq!(
        plan.checksums.download_url,
        format!(
            "{}/westzhao13/go-for-buddy/releases/download/v0.5.0/SHA256SUMS.txt",
            server.base_url
        )
    );
}
