use std::{
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Body,
    extract::State,
    http::{header, Request, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use goforbuddy_core::usage_client::{UsageClient, UsageError};
use tokio::{net::TcpListener, task::JoinHandle};
use url::Url;

const VALID_USAGE: &str = r#"{
  "usage": {
    "rolling": {"status": "active", "percent": 62.4, "resetsAt": "2026-12-10T12:00:00Z"},
    "weekly": {"status": "active", "percent": 31, "resetsAt": 1796990400},
    "monthly": {"status": "active", "percent": 44.6, "resetsAt": "2026-12-22T00:00:00.000Z"}
  }
}"#;

#[derive(Clone)]
enum TestBody {
    Full(String),
    Chunked(Vec<Vec<u8>>),
}

#[derive(Clone)]
struct TestReply {
    status: StatusCode,
    body: TestBody,
    delay: Duration,
}

impl TestReply {
    fn raw(status: StatusCode, body: impl Into<String>) -> Self {
        Self {
            status,
            body: TestBody::Full(body.into()),
            delay: Duration::ZERO,
        }
    }

    fn chunked(status: StatusCode, chunks: Vec<Vec<u8>>) -> Self {
        Self {
            status,
            body: TestBody::Chunked(chunks),
            delay: Duration::ZERO,
        }
    }

    fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

#[derive(Clone, Debug)]
struct CapturedRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    accept: Option<String>,
    user_agent: Option<String>,
}

struct ServerState {
    reply: TestReply,
    requests: Mutex<Vec<CapturedRequest>>,
}

struct TestServer {
    base_url: String,
    state: Arc<ServerState>,
    task: JoinHandle<()>,
}

impl TestServer {
    fn requests(&self) -> Vec<CapturedRequest> {
        self.state.requests.lock().unwrap().clone()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_server(reply: TestReply) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let state = Arc::new(ServerState {
        reply,
        requests: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .fallback(handle_usage)
        .with_state(Arc::clone(&state));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    TestServer {
        base_url: format!("http://127.0.0.1:{}", address.port()),
        state,
        task,
    }
}

async fn handle_usage(State(state): State<Arc<ServerState>>, request: Request<Body>) -> Response {
    let (parts, _) = request.into_parts();
    state.requests.lock().unwrap().push(CapturedRequest {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        authorization: header_value(&parts.headers, header::AUTHORIZATION),
        accept: header_value(&parts.headers, header::ACCEPT),
        user_agent: header_value(&parts.headers, header::USER_AGENT),
    });

    if !state.reply.delay.is_zero() {
        tokio::time::sleep(state.reply.delay).await;
    }

    let body = match &state.reply.body {
        TestBody::Full(body) => Body::from(body.clone()),
        TestBody::Chunked(chunks) => Body::from_stream(futures_util::stream::iter(
            chunks.clone().into_iter().map(Ok::<_, std::io::Error>),
        )),
    };

    (
        state.reply.status,
        [(header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

fn header_value(headers: &header::HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

fn client(server: &TestServer, timeout: Duration) -> UsageClient {
    let endpoint = Url::parse(&format!("{}/zen/go/v1/usage", server.base_url)).unwrap();
    UsageClient::with_endpoint(endpoint, timeout)
}

#[tokio::test]
async fn sends_exact_trimmed_request_contract() {
    let server = spawn_server(TestReply::raw(StatusCode::OK, VALID_USAGE)).await;

    client(&server, Duration::from_secs(1))
        .fetch("  usage-secret-key-123456  ")
        .await
        .expect("usage request must succeed");

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/zen/go/v1/usage");
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer usage-secret-key-123456")
    );
    assert_eq!(requests[0].accept.as_deref(), Some("application/json"));
    assert_eq!(
        requests[0].user_agent.as_deref(),
        Some("opencode-go-bridge/1.0 (WorkBuddy)")
    );
}

#[tokio::test]
async fn oversized_response_with_content_length_maps_to_bad_response() {
    let body = "x".repeat(1024 * 1024 + 1);
    let server = spawn_server(TestReply::raw(StatusCode::OK, body)).await;

    let error = client(&server, Duration::from_secs(1))
        .fetch("usage-secret-key-123456")
        .await
        .expect_err("oversized response must fail");

    assert_eq!(error, UsageError::BadResponse);
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn oversized_chunked_response_maps_to_bad_response() {
    let server = spawn_server(TestReply::chunked(
        StatusCode::OK,
        vec![vec![b'x'; 32 * 1024], vec![b'x'; 1024 * 1024]],
    ))
    .await;

    let error = client(&server, Duration::from_secs(1))
        .fetch("usage-secret-key-123456")
        .await
        .expect_err("oversized chunked response must fail");

    assert_eq!(error, UsageError::BadResponse);
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn successful_response_returns_parsed_usage_windows() {
    let server = spawn_server(TestReply::raw(StatusCode::OK, VALID_USAGE)).await;
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    let snapshot = client(&server, Duration::from_secs(1))
        .fetch("usage-secret-key-123456")
        .await
        .expect("valid usage response must parse");

    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert_eq!(snapshot.rolling.status.as_deref(), Some("active"));
    assert_eq!(snapshot.rolling.percent_text(), "62%");
    assert_eq!(snapshot.weekly.percent_text(), "31%");
    assert_eq!(snapshot.monthly.percent_text(), "45%");
    assert!(snapshot.rolling.resets_at.is_some());
    assert!((before..=after).contains(&snapshot.fetched_at.timestamp()));
}

#[tokio::test]
async fn blank_key_returns_missing_key_without_requesting() {
    let server = spawn_server(TestReply::raw(StatusCode::OK, VALID_USAGE)).await;

    let error = client(&server, Duration::from_secs(1))
        .fetch(" \n\t ")
        .await
        .expect_err("blank key must be rejected");

    assert_eq!(error, UsageError::MissingKey);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn unauthorized_response_maps_to_auth_error_without_leaking_key() {
    const API_KEY: &str = "usage-secret-key-123456";
    let server = spawn_server(TestReply::raw(
        StatusCode::UNAUTHORIZED,
        format!(r#"{{"error":"Bearer {API_KEY}"}}"#),
    ))
    .await;

    let error = client(&server, Duration::from_secs(1))
        .fetch(API_KEY)
        .await
        .expect_err("401 must fail");

    assert_eq!(error, UsageError::Http(401));
    assert_eq!(error.to_string(), "用量接口鉴权失败：请检查 API Key");
    assert!(!format!("{error:?}").contains(API_KEY));
    assert!(!error.to_string().contains(API_KEY));
}

#[tokio::test]
async fn invalid_success_json_maps_to_decode() {
    let server = spawn_server(TestReply::raw(StatusCode::OK, r#"{"usage":{}}"#)).await;

    let error = client(&server, Duration::from_secs(1))
        .fetch("usage-secret-key-123456")
        .await
        .expect_err("invalid usage payload must fail");

    assert_eq!(error, UsageError::Decode);
    assert_eq!(error.to_string(), "用量接口返回格式无法识别");
}

#[tokio::test]
async fn short_timeout_maps_to_redacted_network_error() {
    const API_KEY: &str = "usage-secret-key-123456";
    let server = spawn_server(
        TestReply::raw(StatusCode::OK, VALID_USAGE).delayed(Duration::from_millis(500)),
    )
    .await;
    let endpoint = Url::parse(&format!("{}/zen/go/v1/usage/{API_KEY}", server.base_url)).unwrap();

    let error = UsageClient::with_endpoint(endpoint, Duration::from_millis(50))
        .fetch(API_KEY)
        .await
        .expect_err("short timeout must fail");

    let UsageError::Network(message) = &error else {
        panic!("expected network error, got {error:?}");
    };
    assert!(!message.contains(API_KEY));
    assert!(!format!("{error:?}").contains(API_KEY));
    assert!(!error.to_string().contains(API_KEY));
}

#[test]
fn display_messages_match_the_swift_contract() {
    assert_eq!(
        UsageError::MissingKey.to_string(),
        "未配置 OpenCode Go API Key"
    );
    assert_eq!(UsageError::BadResponse.to_string(), "用量接口响应异常");
    assert_eq!(
        UsageError::Http(401).to_string(),
        "用量接口鉴权失败：请检查 API Key"
    );
    assert_eq!(
        UsageError::Http(403).to_string(),
        "用量接口鉴权失败：请检查 API Key"
    );
    assert_eq!(UsageError::Http(429).to_string(), "用量接口 HTTP 429");
    assert_eq!(UsageError::Decode.to_string(), "用量接口返回格式无法识别");
    assert_eq!(
        UsageError::Network("connection refused".to_string()).to_string(),
        "用量接口请求失败：connection refused"
    );
}
