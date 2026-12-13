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
    update::{CheckOutcome, Platform, UpdateError, Version, CHECKSUMS_ASSET, RELEASES_API_ENV},
    update_client::{UpdateClient, MAX_RELEASE_BYTES},
};
use serde_json::Value;
use tokio::{net::TcpListener, task::JoinHandle};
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
